//! One GitHub sync of the repositories chosen for a connection (ADR-0015).
//!
//! Per repository:
//! 1. `GET /repos/{owner}/{repo}` records GitHub's id, current name and fork parent.
//! 2. Pull requests are listed newest-updated first and read until they are older than
//!    the repository's cursor (minus ten minutes of overlap). The first sync reaches back
//!    30 days; that start (the *floor*) stays fixed for the repository.
//! 3. For each pull request: its reviews, diff comments, conversation comments and
//!    timeline. Only **your** reviews and comments are kept, and review requests that
//!    ask you or were made by you. The pull request itself is kept when you wrote it,
//!    when any of those exist, or when this connection already observes it; then its
//!    commit list is read too.
//! 4. When everything was read, your items GitHub no longer lists for a pull request
//!    are marked "not seen since" (never deleted), and the cursor moves. Anything
//!    incomplete leaves the cursor where it was, so the next sync repeats the work;
//!    storage recognises what it already has.
//!
//! GitHub timestamps are events. Nothing here derives a duration from them.

use std::collections::BTreeSet;

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use worklog_evidence::{
    EmailIdentity, EvidenceItem, EvidenceRevision, EvidenceUid, HostedProvider, HostedRepository,
    IdentitySet, IdentitySource, Provider, ProviderAccount, RemoteRepository, RemoteRepositoryKey,
    RetentionSettings, SyncRunId, SyncRunStatus, github_noreply_emails,
};
use worklog_storage::{EvidenceSourceId, RecordOutcome, SourceRepositoryStatus, SqliteStore};

use crate::api::GitHubApi;
use crate::convert::{self, Context, Parent, request_involves_me};
use crate::error::GitHubError;
use crate::wire;

const CURSOR_VERSION: u32 = 1;

/// Sync limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncOptions {
    /// How far back the first sync of a repository reaches.
    pub backfill_days: u32,
    /// Pages of pull requests read per repository and sync (100 per page).
    pub max_pull_request_pages: usize,
    /// Pages of reviews, comments or timeline events read per pull request.
    pub max_item_pages: usize,
}

impl Default for SyncOptions {
    fn default() -> Self {
        Self {
            backfill_days: 30,
            max_pull_request_pages: 20,
            max_item_pages: 30,
        }
    }
}

/// What one repository's sync did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryReport {
    /// The repository as chosen.
    pub key: RemoteRepositoryKey,
    /// `ok`, `partial` (some work left for the next sync) or `failed`.
    pub status: SyncRunStatus,
    /// Error code, unless `ok`.
    pub error_code: Option<String>,
    /// Actionable explanation, unless `ok`.
    pub error_detail: Option<String>,
    /// Pull requests GitHub returned as updated in the window.
    pub pull_requests_seen: u64,
    /// Pull requests kept (yours, or with your activity).
    pub pull_requests_kept: u64,
    /// Items recorded, new or seen again.
    pub items_recorded: u64,
    /// New revisions stored.
    pub revisions_added: u64,
    /// Items GitHub sent that break a model rule, left out.
    pub items_skipped: u64,
    /// Your items GitHub no longer lists, marked "not seen since".
    pub marked_not_seen: u64,
}

impl RepositoryReport {
    fn new(key: RemoteRepositoryKey) -> Self {
        Self {
            key,
            status: SyncRunStatus::Ok,
            error_code: None,
            error_detail: None,
            pull_requests_seen: 0,
            pull_requests_kept: 0,
            items_recorded: 0,
            revisions_added: 0,
            items_skipped: 0,
            marked_not_seen: 0,
        }
    }

    fn fail(&mut self, status: SyncRunStatus, err: &GitHubError) {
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
pub struct GitHubSyncReport {
    /// The sync run.
    pub run: SyncRunId,
    /// `ok`, `partial` or `failed`.
    pub status: SyncRunStatus,
    /// Error that stopped the whole sync, if any.
    pub error_code: Option<String>,
    /// Its explanation.
    pub error_detail: Option<String>,
    /// Every chosen repository.
    pub repositories: Vec<RepositoryReport>,
    /// Requests sent.
    pub requests: u64,
    /// Core rate limit left, when GitHub said.
    pub rate_limit_remaining: Option<u64>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Cursor {
    version: u32,
    /// Start of the first sync's window; fixed for the repository.
    floor: DateTime<Utc>,
    /// Newest `updated_at` fully processed.
    since: Option<DateTime<Utc>>,
    /// What decided what was kept.
    fingerprint: String,
}

fn cursor_scope(provider_id: u64) -> String {
    format!("github:repo:{provider_id}")
}

/// Identifies what decides which items and content are kept: your account, the body
/// setting and your commit identities. A change re-reads from the floor.
fn fingerprint(
    account: &ProviderAccount,
    identities: &IdentitySet,
    retention: RetentionSettings,
) -> String {
    let enabled: BTreeSet<&str> = identities
        .identities()
        .iter()
        .filter(|identity| identity.enabled)
        .map(|identity| identity.email.as_str())
        .collect();
    let mut hasher = Sha256::new();
    hasher.update(format!("account:{}\n", account.user_id).as_bytes());
    hasher.update(if retention.store_own_bodies {
        b"bodies:on\n".as_slice()
    } else {
        b"bodies:off\n".as_slice()
    });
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

/// Your commit identities plus both GitHub no-reply addresses of the account. Used only
/// to tell which commits of a pull request are yours; nothing is added to settings.
fn identities_with_noreply(
    store: &SqliteStore,
    account: &ProviderAccount,
) -> Result<IdentitySet, GitHubError> {
    let mut identities = store.git_identity_set()?.identities().to_vec();
    if let Ok(noreply) = github_noreply_emails(account.user_id, &account.login) {
        for email in noreply {
            if !identities.iter().any(|i| i.email == email) {
                identities.push(EmailIdentity {
                    email,
                    source: IdentitySource::GitHubNoReply,
                    enabled: true,
                });
            }
        }
    }
    Ok(IdentitySet::new(identities))
}

struct Session<'s, 'a> {
    store: &'s mut SqliteStore,
    api: &'s GitHubApi<'a>,
    source: EvidenceSourceId,
    run: SyncRunId,
    options: SyncOptions,
    account: ProviderAccount,
    identities: IdentitySet,
    retention: RetentionSettings,
}

impl Session<'_, '_> {
    fn ctx(&self) -> Context<'_> {
        Context {
            account: &self.account,
            retention: self.retention,
            identities: &self.identities,
        }
    }

    fn record(
        &mut self,
        revision: &EvidenceRevision,
        report: &mut RepositoryReport,
    ) -> Result<(), GitHubError> {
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

    /// Syncs one repository. Errors after some work was stored leave that work in place.
    fn repository(
        &mut self,
        chosen: &RemoteRepositoryKey,
        report: &mut RepositoryReport,
    ) -> Result<(), GitHubError> {
        let repo: wire::Repository = self.api.get_json(&format!("/repos/{}", chosen.path()))?;
        let malformed = |_| GitHubError::Malformed {
            what: "repository address",
        };
        let canonical = convert::repository_key(&repo.html_url).map_err(malformed)?;
        let fork_parent = repo
            .parent
            .as_ref()
            .map(|parent| convert::repository_key(&parent.html_url))
            .transpose()
            .map_err(malformed)?;
        let hosted = HostedRepository {
            provider: HostedProvider::GitHub,
            instance: "github.com".to_owned(),
            provider_id: repo.id,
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
                "GitHub now calls this repository {}, which you excluded; it is not synced",
                canonical.path()
            ));
            return Ok(());
        }

        let scope = cursor_scope(repo.id);
        let fingerprint = fingerprint(&self.account, &self.identities, self.retention);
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

        let listing = self.api.list::<wire::PullRequest>(
            &format!(
                "/repos/{}/pulls?state=all&sort=updated&direction=desc&per_page=100",
                repo.full_name
            ),
            self.options.max_pull_request_pages,
            |page| page.last().is_some_and(|pr| pr.updated_at >= window_start),
        )?;
        let mut pull_requests: Vec<wire::PullRequest> = listing
            .items
            .into_iter()
            .filter(|pr| pr.updated_at >= window_start)
            .collect();
        pull_requests.sort_by_key(|pr| pr.updated_at);
        report.pull_requests_seen = pull_requests.len() as u64;
        let mut complete = listing.complete;
        let mut newest = since;
        for pr in &pull_requests {
            match self.pull_request(&repo.full_name, &canonical, floor, pr, report) {
                Ok(true) => {}
                Ok(false) => complete = false,
                // Deleted between listing and reading: nothing to keep, nothing lost.
                Err(GitHubError::NotFound) => report.items_skipped += 1,
                Err(err) => return Err(err),
            }
            newest = newest.max(Some(pr.updated_at));
        }
        if complete {
            let cursor = Cursor {
                version: CURSOR_VERSION,
                floor,
                since: newest,
                fingerprint,
            };
            let text = serde_json::to_string(&cursor)
                .map_err(|_| GitHubError::Malformed { what: "cursor" })?;
            self.store
                .set_sync_cursor(self.source, &scope, &text, self.api.now())?;
        } else {
            report.incomplete(
                "more pull requests or comments than one sync reads; the next sync continues",
            );
        }
        Ok(())
    }

    /// Reads and stores one pull request. Returns whether everything was read.
    fn pull_request(
        &mut self,
        full_name: &str,
        repository: &RemoteRepositoryKey,
        floor: DateTime<Utc>,
        pr: &wire::PullRequest,
        report: &mut RepositoryReport,
    ) -> Result<bool, GitHubError> {
        let parent = Parent {
            change_request: EvidenceItem::github_pull_request(pr.id).uid().clone(),
            repository: repository.clone(),
        };
        let pages = self.options.max_item_pages;
        let n = pr.number;
        let reviews = self.api.list::<wire::Review>(
            &format!("/repos/{full_name}/pulls/{n}/reviews?per_page=100"),
            pages,
            |_| true,
        )?;
        let diff_comments = self.api.list::<wire::ReviewComment>(
            &format!("/repos/{full_name}/pulls/{n}/comments?per_page=100"),
            pages,
            |_| true,
        )?;
        let comments = self.api.list::<wire::IssueComment>(
            &format!("/repos/{full_name}/issues/{n}/comments?per_page=100"),
            pages,
            |_| true,
        )?;
        let timeline = self.api.list::<wire::TimelineEvent>(
            &format!("/repos/{full_name}/issues/{n}/timeline?per_page=100"),
            pages,
            |_| true,
        )?;
        let complete =
            reviews.complete && diff_comments.complete && comments.complete && timeline.complete;

        let ctx = self.ctx();
        let mut mine: Vec<EvidenceRevision> = Vec::new();
        let mut listed: BTreeSet<EvidenceUid> = BTreeSet::new();
        let mut skipped = 0;
        let mut keep = |result: Result<Option<EvidenceRevision>, _>,
                        is_mine: fn(&EvidenceRevision) -> bool| {
            match result {
                Ok(Some(revision)) if is_mine(&revision) => {
                    listed.insert(revision.item().uid().clone());
                    if revision.occurred_at() >= floor {
                        mine.push(revision);
                    }
                }
                Ok(_) => {}
                Err(_) => skipped += 1,
            }
        };
        let by_me: fn(&EvidenceRevision) -> bool = |r| r.actor().is_me();
        for review in &reviews.items {
            keep(convert::review(&ctx, &parent, review), by_me);
        }
        for comment in &diff_comments.items {
            keep(
                convert::review_comment(&ctx, &parent, comment).map(Some),
                by_me,
            );
        }
        for comment in &comments.items {
            keep(
                convert::issue_comment(&ctx, &parent, comment).map(Some),
                by_me,
            );
        }
        for event in &timeline.items {
            keep(
                convert::review_request(&ctx, &parent, event),
                request_involves_me,
            );
        }
        report.items_skipped += skipped;

        let authored = ctx.actor(pr.user.as_ref()).is_ok_and(|actor| actor.is_me());
        let keep_pr = authored
            || !mine.is_empty()
            || self
                .store
                .is_observed_by(self.source, &parent.change_request)?;
        if !keep_pr {
            return Ok(complete);
        }
        // At most 250 commits (three pages); GitHub lists no more.
        let commits = self.api.list::<wire::PullRequestCommit>(
            &format!("/repos/{full_name}/pulls/{n}/commits?per_page=100"),
            3,
            |_| true,
        )?;
        let revision = match convert::pull_request(&self.ctx(), pr, &commits.items) {
            Ok(revision) => revision,
            Err(err) => {
                tracing::warn!(error = %err, "pull request left out: it breaks a model rule");
                report.items_skipped += 1;
                return Ok(complete);
            }
        };
        report.pull_requests_kept += 1;
        self.record(&revision, report)?;
        for item in &mine {
            self.record(item, report)?;
        }
        if complete {
            let gone: Vec<EvidenceUid> = self
                .store
                .observed_change_request_items(self.source, &parent.change_request)?
                .into_iter()
                .filter(|uid| !listed.contains(uid))
                .collect();
            if !gone.is_empty() {
                report.marked_not_seen += self.store.mark_not_seen(&gone, self.api.now())? as u64;
            }
        }
        Ok(complete)
    }
}

/// Syncs every repository chosen for a GitHub connection. Repositories that fail are
/// reported and the others continue, unless the failure would repeat for every
/// repository (token rejected, rate limit, network). Works whether or not tracking runs.
///
/// # Errors
/// [`GitHubError::Store`] when storage fails before the run is logged; any other problem
/// is in the report.
pub fn sync_github(
    store: &mut SqliteStore,
    api: &GitHubApi<'_>,
    source: EvidenceSourceId,
    options: SyncOptions,
) -> Result<GitHubSyncReport, GitHubError> {
    let connection = store
        .evidence_sources()?
        .into_iter()
        .find(|s| s.id == source && s.provider == Provider::GitHub)
        .ok_or(GitHubError::Store(worklog_core::StoreError::NotFound {
            entity: "GitHub connection",
            id: source.0,
        }))?;
    let account = connection.account.ok_or(GitHubError::AccountMismatch)?;
    let chosen = store.source_repositories(source)?;
    let identities = identities_with_noreply(store, &account)?;
    let retention = store.retention_settings()?;
    let run = store.start_sync_run(source, api.now())?;
    let mut reports: Vec<RepositoryReport> = chosen
        .iter()
        .map(|c| RepositoryReport::new(c.key.clone()))
        .collect();

    let mut stopped: Option<GitHubError> = match api.get_json::<wire::User>("/user") {
        Ok(user) if user.id == account.user_id => None,
        Ok(_) => Some(GitHubError::AccountMismatch),
        Err(err) => Some(err),
    };
    {
        let mut session = Session {
            store,
            api,
            source,
            run,
            options,
            account,
            identities,
            retention,
        };
        for (repo, report) in chosen.iter().zip(reports.iter_mut()) {
            if let Some(err) = &stopped {
                report.fail(SyncRunStatus::Failed, err);
                continue;
            }
            if repo.excluded {
                report.status = SyncRunStatus::Failed;
                report.error_code = Some("excluded".to_owned());
                report.error_detail = Some("excluded repositories are not synced".to_owned());
                continue;
            }
            if let Err(err) = session.repository(&repo.key, report) {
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
                pull_requests_seen: report.pull_requests_seen,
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
        repositories = reports.len(),
        requests = api.requests(),
        "GitHub sync finished"
    );
    Ok(GitHubSyncReport {
        run,
        status,
        error_code: stopped.as_ref().map(|err| err.code().to_owned()),
        error_detail: stopped.as_ref().map(ToString::to_string),
        repositories: reports,
        requests: api.requests(),
        rate_limit_remaining: api.rate_limit_remaining(),
    })
}
