//! One GitLab sync of the projects chosen for a connection (ADR-0016).
//!
//! Per project:
//! 1. `GET /projects/:path` records GitLab's id, current path and fork parent.
//! 2. Merge requests updated since the project's cursor (minus ten minutes of overlap)
//!    are listed with `updated_after`, newest first. The first sync reaches back 30
//!    days; that start (the *floor*) stays fixed for the project.
//! 3. For each merge request: its discussions and its approval state. Only **your**
//!    comments, approvals and unapprovals are kept. The merge request itself is kept when
//!    you wrote it, when you are a requested reviewer, when any of those exist, or when
//!    this connection already observes it; then its commit list is read too.
//! 4. When everything was read, your comments GitLab no longer lists are marked "not seen
//!    since" (never deleted), and the cursor moves. Anything incomplete leaves the cursor
//!    where it was; storage recognises what it already has.
//!
//! **Approvals.** Your current approval is recorded from the approval state, timed by
//! `approved_at` (recent versions; confirmed on 19.5.8-ee). Approval history (earlier
//! approvals, unapprovals, and approvals on versions without `approved_at`) needs
//! GitLab's system notes, whose wording is not an API contract. They are used only once
//! the wording is confirmed on this instance: an approver in the approval state has an
//! "approved this merge request" note (within ten minutes of `approved_at` when GitLab
//! gives it). Until then no unapproval is recorded, and an approval without
//! `approved_at` has no time and is left out. An approval note within ten minutes of an
//! approval already recorded from `approved_at` is that approval, not another one.
//! Confirmation re-reads from the floor.
//!
//! GitLab timestamps are events. Nothing here derives a duration from them.

use std::collections::{BTreeSet, HashMap};

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use worklog_evidence::{
    EvidenceItem, EvidenceRevision, EvidenceUid, GitLabApprovalKey, GitLabInstance, HostedProvider,
    HostedRepository, IdentitySet, Provider, ProviderAccount, RemoteRepository,
    RemoteRepositoryKey, RetentionSettings, SyncRunId, SyncRunStatus,
};
use worklog_storage::{EvidenceSourceId, RecordOutcome, SourceRepositoryStatus, SqliteStore};

use crate::api::{GitLabApi, project_id_path};
use crate::convert::{self, Context, Parent, Skip, SystemNote, system_note};
use crate::error::GitLabError;
use crate::wire;

const CURSOR_VERSION: u32 = 1;
const INSTANCE_SCOPE: &str = "gitlab:instance";
/// How far an approval note may be from `approved_at` to confirm the wording.
const CONFIRM_WINDOW_MINUTES: i64 = 10;

/// Sync limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncOptions {
    /// How far back the first sync of a project reaches.
    pub backfill_days: u32,
    /// Pages of merge requests read per project and sync (100 per page).
    pub max_merge_request_pages: usize,
    /// Pages of discussions read per merge request.
    pub max_discussion_pages: usize,
    /// Pages of commits read per merge request (100 per page).
    pub max_commit_pages: usize,
}

impl Default for SyncOptions {
    fn default() -> Self {
        Self {
            backfill_days: 30,
            max_merge_request_pages: 20,
            max_discussion_pages: 30,
            max_commit_pages: 3,
        }
    }
}

/// What one project's sync did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectReport {
    /// The project as chosen.
    pub key: RemoteRepositoryKey,
    /// `ok`, `partial` (some work left for the next sync) or `failed`.
    pub status: SyncRunStatus,
    /// Error code, unless `ok`.
    pub error_code: Option<String>,
    /// Actionable explanation, unless `ok`.
    pub error_detail: Option<String>,
    /// Merge requests GitLab returned as updated in the window.
    pub merge_requests_seen: u64,
    /// Merge requests kept (yours, asking you to review, or with your activity).
    pub merge_requests_kept: u64,
    /// Items recorded, new or seen again.
    pub items_recorded: u64,
    /// New revisions stored.
    pub revisions_added: u64,
    /// Items GitLab sent that break a model rule, left out.
    pub items_skipped: u64,
    /// Your comments GitLab no longer lists, marked "not seen since".
    pub marked_not_seen: u64,
    /// Your approvals left out because GitLab gives no time for them.
    pub approvals_without_time: u64,
    /// Merge requests whose approval state GitLab did not return.
    pub approvals_unavailable: u64,
}

impl ProjectReport {
    fn new(key: RemoteRepositoryKey) -> Self {
        Self {
            key,
            status: SyncRunStatus::Ok,
            error_code: None,
            error_detail: None,
            merge_requests_seen: 0,
            merge_requests_kept: 0,
            items_recorded: 0,
            revisions_added: 0,
            items_skipped: 0,
            marked_not_seen: 0,
            approvals_without_time: 0,
            approvals_unavailable: 0,
        }
    }

    fn fail(&mut self, status: SyncRunStatus, err: &GitLabError) {
        self.status = status;
        self.error_code = Some(err.code().to_owned());
        self.error_detail = Some(err.to_string());
    }

    fn incomplete(&mut self, detail: &str) {
        if self.status == SyncRunStatus::Ok {
            self.status = SyncRunStatus::Partial;
            self.error_code = Some("incomplete".to_owned());
            self.error_detail = Some(detail.to_owned());
        }
    }
}

/// What one sync did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitLabSyncReport {
    /// The sync run.
    pub run: SyncRunId,
    /// `ok`, `partial` or `failed`.
    pub status: SyncRunStatus,
    /// Error that stopped the whole sync, if any.
    pub error_code: Option<String>,
    /// Its explanation.
    pub error_detail: Option<String>,
    /// Every chosen project.
    pub projects: Vec<ProjectReport>,
    /// Requests sent.
    pub requests: u64,
    /// Rate limit left, when GitLab said.
    pub rate_limit_remaining: Option<u64>,
    /// The instance's version, when it said.
    pub gitlab_version: Option<String>,
    /// Whether approval history from system notes is in use on this instance.
    pub approval_history: bool,
}

/// What the connector has learned about the instance. Bookkeeping, kept in
/// `sync_cursors`; never evidence.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Capabilities {
    /// Last version reported.
    version: Option<String>,
    /// `approved_by[].approved_at` is returned: `None` until an approval was seen.
    approved_at: Option<bool>,
    /// The approval system-note wording was confirmed on this instance.
    approval_notes_confirmed: bool,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Cursor {
    version: u32,
    /// Start of the first sync's window; fixed for the project.
    floor: DateTime<Utc>,
    /// Newest `updated_at` fully processed.
    since: Option<DateTime<Utc>>,
    /// What decided what was kept.
    fingerprint: String,
}

fn cursor_scope(project_id: u64) -> String {
    format!("gitlab:project:{project_id}")
}

/// Identifies what decides which items are kept: your account, the body setting, your
/// commit identities and the approval capabilities. A change re-reads from the floor.
fn fingerprint(
    account: &ProviderAccount,
    identities: &IdentitySet,
    retention: RetentionSettings,
    caps: &Capabilities,
) -> String {
    let enabled: BTreeSet<&str> = identities
        .identities()
        .iter()
        .filter(|identity| identity.enabled)
        .map(|identity| identity.email.as_str())
        .collect();
    let mut hasher = Sha256::new();
    hasher.update(format!("account:{}\n", account.user_id).as_bytes());
    hasher.update(format!("bodies:{}\n", retention.store_own_bodies).as_bytes());
    hasher.update(
        format!(
            "approval-notes:{}:{:?}\n",
            caps.approval_notes_confirmed, caps.approved_at
        )
        .as_bytes(),
    );
    for email in enabled {
        hasher.update(email.as_bytes());
        hasher.update(b"\n");
    }
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Secs, true)
}

/// The instance's version: `/metadata` (15.2+), else `/version`. Unknown is fine.
fn version(api: &GitLabApi<'_>) -> Option<String> {
    api.get_json::<wire::Metadata>("/metadata")
        .or_else(|_| api.get_json::<wire::Metadata>("/version"))
        .ok()
        .map(|m| m.version)
}

struct Session<'s, 'a> {
    store: &'s mut SqliteStore,
    api: &'s GitLabApi<'a>,
    source: EvidenceSourceId,
    run: SyncRunId,
    options: SyncOptions,
    instance: GitLabInstance,
    account: ProviderAccount,
    identities: IdentitySet,
    retention: RetentionSettings,
    caps: Capabilities,
    source_projects: HashMap<u64, Option<RemoteRepositoryKey>>,
}

impl Session<'_, '_> {
    fn ctx(&self) -> Context<'_> {
        Context {
            instance: &self.instance,
            account: &self.account,
            retention: self.retention,
            identities: &self.identities,
        }
    }

    fn record(
        &mut self,
        revision: &EvidenceRevision,
        report: &mut ProjectReport,
    ) -> Result<(), GitLabError> {
        let at = self.api.now();
        if let RecordOutcome::Recorded(outcome) =
            self.store
                .record_evidence(self.source, self.run, revision, at)?
        {
            report.items_recorded += 1;
            if outcome.inserts_revision() {
                report.revisions_added += 1;
            }
        }
        Ok(())
    }

    /// The project a fork merge request comes from; `None` when it is not visible.
    fn source_project(&mut self, id: u64) -> Option<RemoteRepositoryKey> {
        if let Some(known) = self.source_projects.get(&id) {
            return known.clone();
        }
        let key = self
            .api
            .get_json::<wire::Project>(&format!("/projects/{id}"))
            .ok()
            .and_then(|p| convert::project_key(&self.instance, &p.web_url).ok());
        self.source_projects.insert(id, key.clone());
        key
    }

    /// Learns from one approval state whether the instance gives `approved_at` and
    /// whether its approval-note wording matches.
    fn learn(&mut self, approvals: &wire::Approvals, discussions: &[wire::Discussion]) {
        if approvals.approved_by.is_empty() {
            return;
        }
        self.caps.approved_at = Some(
            approvals
                .approved_by
                .iter()
                .all(|a| a.approved_at.is_some()),
        );
        if self.caps.approval_notes_confirmed {
            return;
        }
        let window = Duration::minutes(CONFIRM_WINDOW_MINUTES);
        let confirmed = approvals.approved_by.iter().any(|approver| {
            discussions.iter().flat_map(|d| &d.notes).any(|note| {
                system_note(note) == Some(SystemNote::Approved)
                    && note
                        .author
                        .as_ref()
                        .is_some_and(|a| a.id == approver.user.id)
                    && approver
                        .approved_at
                        .is_none_or(|at| (note.created_at - at).abs() <= window)
            })
        });
        if confirmed {
            tracing::info!(instance = %self.instance.key(), "approval note wording confirmed");
            self.caps.approval_notes_confirmed = true;
        }
    }

    /// Syncs one project. Errors after some work was stored leave that work in place.
    fn project(
        &mut self,
        chosen: &RemoteRepositoryKey,
        report: &mut ProjectReport,
    ) -> Result<(), GitLabError> {
        let id_path = project_id_path(&self.instance, chosen).ok_or(GitLabError::Malformed {
            what: "project not on this GitLab instance",
        })?;
        let project: wire::Project = self.api.get_json(&format!("/projects/{id_path}"))?;
        let malformed = |_| GitLabError::Malformed {
            what: "project address",
        };
        let canonical =
            convert::project_key(&self.instance, &project.web_url).map_err(malformed)?;
        let fork_parent = project
            .forked_from_project
            .as_ref()
            .and_then(|parent| convert::project_key(&self.instance, &parent.web_url).ok());
        let hosted = HostedRepository {
            provider: HostedProvider::GitLab,
            instance: self.instance.key().to_owned(),
            provider_id: project.id,
            fork_parent,
        };
        let now = self.api.now();
        for key in [&canonical, chosen] {
            let repository =
                RemoteRepository::hosted(key.clone(), hosted.clone()).map_err(malformed)?;
            self.store.upsert_remote_repository(&repository, now)?;
        }
        if self
            .store
            .remote_repository(&canonical)?
            .is_some_and(|stored| stored.excluded)
        {
            report.status = SyncRunStatus::Failed;
            report.error_code = Some("excluded".to_owned());
            report.error_detail = Some(format!(
                "GitLab now calls this project {}, which you excluded; it is not synced",
                canonical.path()
            ));
            return Ok(());
        }

        let scope = cursor_scope(project.id);
        let fingerprint = fingerprint(&self.account, &self.identities, self.retention, &self.caps);
        let stored: Option<Cursor> = self
            .store
            .sync_cursor(self.source, &scope)?
            .and_then(|text| serde_json::from_str(&text).ok())
            .filter(|c: &Cursor| c.version == CURSOR_VERSION);
        let floor = stored.as_ref().map_or(
            now - Duration::days(i64::from(self.options.backfill_days)),
            |c| c.floor,
        );
        let since = stored
            .as_ref()
            .filter(|c| c.fingerprint == fingerprint)
            .and_then(|c| c.since);
        let window_start = since.map_or(floor, |since| (since - Duration::minutes(10)).max(floor));

        let listing = self.api.list::<wire::MergeRequest>(
            &format!(
                "/projects/{}/merge_requests?state=all&order_by=updated_at&sort=desc&per_page=100&updated_after={}",
                project.id,
                iso(window_start)
            ),
            self.options.max_merge_request_pages,
            |page| page.last().is_some_and(|mr| mr.updated_at >= window_start),
        )?;
        let mut merge_requests: Vec<wire::MergeRequest> = listing
            .items
            .into_iter()
            .filter(|mr| mr.updated_at >= window_start)
            .collect();
        merge_requests.sort_by_key(|mr| mr.updated_at);
        report.merge_requests_seen = merge_requests.len() as u64;
        let mut complete = listing.complete;
        let mut newest = since;
        for mr in &merge_requests {
            match self.merge_request(project.id, &canonical, floor, mr, report) {
                Ok(true) => {}
                Ok(false) => complete = false,
                // Deleted or hidden between listing and reading: nothing lost.
                Err(GitLabError::NotFound) => report.items_skipped += 1,
                Err(err) => return Err(err),
            }
            newest = newest.max(Some(mr.updated_at));
        }
        if complete {
            let cursor = Cursor {
                version: CURSOR_VERSION,
                floor,
                since: newest,
                fingerprint,
            };
            let text = serde_json::to_string(&cursor)
                .map_err(|_| GitLabError::Malformed { what: "cursor" })?;
            self.store
                .set_sync_cursor(self.source, &scope, &text, self.api.now())?;
        } else {
            report.incomplete(
                "more merge requests or comments than one sync reads; the next sync continues",
            );
        }
        Ok(())
    }

    /// Reads and stores one merge request. Returns whether everything was read.
    #[expect(clippy::too_many_lines, reason = "one merge request's rules, in order")]
    fn merge_request(
        &mut self,
        project_id: u64,
        repository: &RemoteRepositoryKey,
        floor: DateTime<Utc>,
        mr: &wire::MergeRequest,
        report: &mut ProjectReport,
    ) -> Result<bool, GitLabError> {
        let parent = Parent {
            id: mr.id,
            change_request: EvidenceItem::gitlab_merge_request(&self.instance, mr.id)
                .uid()
                .clone(),
            repository: repository.clone(),
            web_url: mr.web_url.clone(),
        };
        let base = format!("/projects/{project_id}/merge_requests/{}", mr.iid);
        let discussions = self.api.list::<wire::Discussion>(
            &format!("{base}/discussions?per_page=100"),
            self.options.max_discussion_pages,
            |_| true,
        )?;
        let approvals = match self
            .api
            .get_json::<wire::Approvals>(&format!("{base}/approvals"))
        {
            Ok(approvals) => Some(approvals),
            // Not offered by this version or edition, or not to this role.
            Err(GitLabError::NotFound | GitLabError::Forbidden) => {
                report.approvals_unavailable += 1;
                None
            }
            Err(err) => return Err(err),
        };
        if let Some(approvals) = &approvals {
            self.learn(approvals, &discussions.items);
        }
        let complete = discussions.complete;

        let ctx = self.ctx();
        let me = self.account.user_id;
        let mine_by = |user: Option<&wire::User>| user.is_some_and(|u| u.id == me);
        let mut mine: Vec<EvidenceRevision> = Vec::new();
        let mut listed: BTreeSet<EvidenceUid> = BTreeSet::new();
        let mut skipped = 0;
        let mut keep =
            |result: Result<EvidenceRevision, _>, mine: &mut Vec<EvidenceRevision>| match result {
                Ok(revision) => {
                    listed.insert(revision.item().uid().clone());
                    if revision.occurred_at() >= floor
                        && !mine.iter().any(|m| m.item().uid() == revision.item().uid())
                    {
                        mine.push(revision);
                    }
                }
                Err(_) => skipped += 1,
            };

        // Your comments.
        for discussion in &discussions.items {
            for note in &discussion.notes {
                if !note.system && mine_by(note.author.as_ref()) {
                    keep(convert::note(&ctx, &parent, discussion, note), &mut mine);
                }
            }
        }
        let my_notes = |kind: SystemNote| {
            discussions
                .items
                .iter()
                .flat_map(|d| &d.notes)
                .filter(move |n| system_note(n) == Some(kind) && mine_by(n.author.as_ref()))
        };
        // Your current approval: `approved_at` is its time.
        let window = Duration::minutes(CONFIRM_WINDOW_MINUTES);
        let mut current: Vec<DateTime<Utc>> = Vec::new();
        if let Some(approvals) = &approvals {
            for approver in approvals.approved_by.iter().filter(|a| a.user.id == me) {
                if let Some(at) = approver.approved_at {
                    current.push(at);
                    keep(
                        convert::approval(
                            &ctx,
                            &parent,
                            &approver.user,
                            GitLabApprovalKey::ApprovedAt(at),
                            at,
                        ),
                        &mut mine,
                    );
                } else if !self.caps.approval_notes_confirmed {
                    // No time and no confirmed note: not an item (ADR-0009).
                    report.approvals_without_time += 1;
                }
            }
        }
        // Approval history from confirmed system notes. An approval note within ten
        // minutes of an approval recorded from `approved_at` (now or in an earlier sync)
        // is that approval, not another one.
        if self.caps.approval_notes_confirmed {
            let prefix = format!("gitlab:{}:approval:{}:{me}:", self.instance.key(), mr.id);
            current.extend(
                self.store
                    .observed_change_request_items(self.source, &parent.change_request)?
                    .iter()
                    .filter_map(|uid| uid.as_str().strip_prefix(&prefix))
                    .filter_map(|at| DateTime::parse_from_rfc3339(at).ok())
                    .map(|at| at.with_timezone(&Utc)),
            );
            for note in my_notes(SystemNote::Approved) {
                if current
                    .iter()
                    .any(|at| (note.created_at - *at).abs() <= window)
                {
                    continue;
                }
                if let Some(author) = &note.author {
                    keep(
                        convert::approval(
                            &ctx,
                            &parent,
                            author,
                            GitLabApprovalKey::Note(note.id),
                            note.created_at,
                        ),
                        &mut mine,
                    );
                }
            }
            for note in my_notes(SystemNote::Unapproved) {
                if let Some(author) = &note.author {
                    keep(convert::unapproval(&ctx, &parent, author, note), &mut mine);
                }
            }
        }
        report.items_skipped += skipped;

        let authored = mine_by(mr.author.as_ref());
        let asked = mr.reviewers.iter().flatten().any(|r| r.id == me);
        let keep_mr = authored
            || asked
            || !mine.is_empty()
            || self
                .store
                .is_observed_by(self.source, &parent.change_request)?;
        if !keep_mr {
            return Ok(complete);
        }
        let commits = self.api.list::<wire::Commit>(
            &format!("{base}/commits?per_page=100"),
            self.options.max_commit_pages,
            |_| true,
        )?;
        let source = mr
            .source_project_id
            .filter(|id| *id != mr.target_project_id)
            .and_then(|id| self.source_project(id));
        let revision = match convert::merge_request(
            &self.ctx(),
            mr,
            repository,
            source,
            &commits.items,
            !commits.complete,
        ) {
            Ok(revision) => revision,
            Err(Skip::UnknownState) => {
                tracing::warn!("merge request left out: GitLab reported an unknown state");
                report.items_skipped += 1;
                return Ok(complete);
            }
            Err(Skip::Model(err)) => {
                tracing::warn!(error = %err, "merge request left out: it breaks a model rule");
                report.items_skipped += 1;
                return Ok(complete);
            }
        };
        report.merge_requests_kept += 1;
        self.record(&revision, report)?;
        for item in &mine {
            self.record(item, report)?;
        }
        if complete {
            let note_prefix = format!("gitlab:{}:note:", self.instance.key());
            let gone: Vec<EvidenceUid> = self
                .store
                .observed_change_request_items(self.source, &parent.change_request)?
                .into_iter()
                .filter(|uid| uid.as_str().starts_with(&note_prefix) && !listed.contains(uid))
                .collect();
            if !gone.is_empty() {
                report.marked_not_seen += self.store.mark_not_seen(&gone, self.api.now())? as u64;
            }
        }
        Ok(complete)
    }
}

/// Syncs every project chosen for a GitLab connection. Projects that fail are reported
/// and the others continue, unless the failure would repeat for every project (token
/// rejected or without `read_api`, rate limit, network). Works whether or not tracking
/// runs.
///
/// # Errors
/// [`GitLabError::Store`] when storage fails before the run is logged; any other problem
/// is in the report.
#[expect(clippy::too_many_lines, reason = "the run's bookkeeping, in order")]
pub fn sync_gitlab(
    store: &mut SqliteStore,
    api: &GitLabApi<'_>,
    source: EvidenceSourceId,
    options: SyncOptions,
) -> Result<GitLabSyncReport, GitLabError> {
    let connection = store
        .evidence_sources()?
        .into_iter()
        .find(|s| s.id == source && s.provider == Provider::GitLab)
        .ok_or(GitLabError::Store(worklog_core::StoreError::NotFound {
            entity: "GitLab connection",
            id: source.0,
        }))?;
    if connection.instance != api.instance().key() {
        return Err(GitLabError::AccountMismatch);
    }
    let account = connection.account.ok_or(GitLabError::AccountMismatch)?;
    let chosen = store.source_repositories(source)?;
    let identities = store.git_identity_set()?;
    let retention = store.retention_settings()?;
    let mut caps: Capabilities = store
        .sync_cursor(source, INSTANCE_SCOPE)?
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    let run = store.start_sync_run(source, api.now())?;
    let mut reports: Vec<ProjectReport> = chosen
        .iter()
        .map(|c| ProjectReport::new(c.key.clone()))
        .collect();

    let mut stopped: Option<GitLabError> = match api.get_json::<wire::User>("/user") {
        Ok(user) if user.id == account.user_id => None,
        Ok(_) => Some(GitLabError::AccountMismatch),
        Err(GitLabError::NotFound) => Some(GitLabError::NotGitLab),
        Err(err) => Some(err),
    };
    if stopped.is_none() {
        caps.version = version(api).or(caps.version);
    }
    let before = caps.clone();
    {
        let mut session = Session {
            store,
            api,
            source,
            run,
            options,
            instance: api.instance().clone(),
            account,
            identities,
            retention,
            caps,
            source_projects: HashMap::new(),
        };
        for (project, report) in chosen.iter().zip(reports.iter_mut()) {
            if let Some(err) = &stopped {
                report.fail(SyncRunStatus::Failed, err);
                continue;
            }
            if project.excluded {
                report.status = SyncRunStatus::Failed;
                report.error_code = Some("excluded".to_owned());
                report.error_detail = Some("excluded projects are not synced".to_owned());
                continue;
            }
            if let Err(err) = session.project(&project.key, report) {
                let status = if report.items_recorded > 0 {
                    SyncRunStatus::Partial
                } else {
                    SyncRunStatus::Failed
                };
                report.fail(status, &err);
                if err.stops_sync() {
                    stopped = Some(err);
                }
            }
        }
        caps = session.caps;
    }
    if caps != before {
        let text = serde_json::to_string(&caps).map_err(|_| GitLabError::Malformed {
            what: "capabilities",
        })?;
        store.set_sync_cursor(source, INSTANCE_SCOPE, &text, api.now())?;
    }
    for report in &reports {
        store.record_source_repository_status(
            source,
            &report.key,
            &SourceRepositoryStatus {
                status: report.status,
                last_sync_at: api.now(),
                last_ok_at: None,
                error_code: report.error_code.clone(),
                error_detail: report.error_detail.clone(),
                pull_requests_seen: report.merge_requests_seen,
                items_recorded: report.items_recorded,
            },
        )?;
    }

    let failed = reports
        .iter()
        .filter(|r| r.status == SyncRunStatus::Failed)
        .count();
    let nothing_recorded = reports.iter().all(|r| r.items_recorded == 0);
    let all_failed = !reports.is_empty() && failed == reports.len();
    let status = if (stopped.is_some() && nothing_recorded) || all_failed {
        SyncRunStatus::Failed
    } else if reports.iter().any(|r| r.status != SyncRunStatus::Ok) || stopped.is_some() {
        SyncRunStatus::Partial
    } else {
        SyncRunStatus::Ok
    };
    let code = stopped
        .as_ref()
        .map(|err| err.code().to_owned())
        .or_else(|| reports.iter().find_map(|r| r.error_code.clone()));
    store.finish_sync_run(
        run,
        status,
        api.now(),
        (status != SyncRunStatus::Ok).then_some(code.as_deref().unwrap_or("incomplete")),
    )?;
    tracing::info!(
        run = run.0,
        status = %status,
        projects = reports.len(),
        requests = api.requests(),
        "GitLab sync finished"
    );
    Ok(GitLabSyncReport {
        run,
        status,
        error_code: stopped.as_ref().map(|err| err.code().to_owned()),
        error_detail: stopped.as_ref().map(ToString::to_string),
        projects: reports,
        requests: api.requests(),
        rate_limit_remaining: api.rate_limit_remaining(),
        gitlab_version: caps.version,
        approval_history: caps.approval_notes_confirmed,
    })
}
