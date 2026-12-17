//! Your development activity in the export (schema 1.2, Stage 12).
//!
//! [`build_export_with_activity`] builds the 1.1 document with
//! [`build_export_with_entries`] and adds your events, the repositories they use and the
//! links between events and approved entries. It never changes a 1.0 or 1.1 field except
//! `schemaVersion` and the `projects` list, which also names the projects of events and
//! repositories.
//!
//! The input still carries everything stored about an event. Only these fields reach the
//! file: kind, time, action, the pull/merge request's number, title, state and branches,
//! a commit's subject, 7-character SHA and line counts, project, repository path, and the
//! ticket keys found in the title and source branch ([`ticket_keys`]).
//! Never the URL, any body, file paths, the GitLab host, uids, full SHAs, folders on your
//! computer, or anyone else (authors, reviewers, committers).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use chrono::{NaiveDate, TimeZone};
use worklog_core::{DayRecords, PrivacyPolicy};
use worklog_evidence::{
    ChangeRequestAttributes, EvidenceAttributes, EvidenceKind, EvidenceRevision, EvidenceUid,
    HostedProvider, ProjectId, RepositoryRef, ReviewRequestAction, SubmittedReviewState,
};

use crate::build::ExportOptions;
use crate::entries::{EntryInput, build_export_with_entries};
use crate::range::ExportDays;
use crate::ticket::ticket_keys;
use crate::v1;

/// Length of [`v1::ActivityEvent::short_sha`].
pub const SHORT_SHA_LEN: usize = 7;

/// One of your events on an exported day.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivityEventInput {
    /// The exported day it falls in; an event of another day is not written.
    pub date: NaiveDate,
    /// Its current revision. Only your own events belong here.
    pub revision: EvidenceRevision,
    /// Its project.
    pub project: Option<ProjectId>,
    /// The repository it happened in, one of [`ActivityInput::repositories`].
    pub repository: Option<RepositoryRef>,
}

/// A repository the events use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryInput {
    /// Its identity (only a remote's path is written).
    pub repository: RepositoryRef,
    /// The provider hosting it.
    pub provider: Option<HostedProvider>,
    /// Its linked project.
    pub project: Option<ProjectId>,
}

/// Your development activity for an export, read in the same snapshot as the records.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActivityInput {
    /// Your events, oldest first.
    pub events: Vec<ActivityEventInput>,
    /// The repositories they use.
    pub repositories: Vec<RepositoryInput>,
    /// Pull and merge requests the events refer to (reviews, approvals, comments), by
    /// the uid in their revision; their author may be someone else.
    pub change_requests: Vec<EvidenceRevision>,
}

/// Builds the export document with your approved entries and your development activity
/// (schema 1.2).
///
/// Everything [`build_export_with_entries`] writes is unchanged, except
/// `schemaVersion` and that `projects` also lists the projects of events and
/// repositories. Requirements on `records`, `policy` and `tz` are those of
/// [`crate::build_export`].
#[must_use]
pub fn build_export_with_activity<Tz: TimeZone>(
    days: &ExportDays,
    tz: &Tz,
    records: &DayRecords,
    policy: &PrivacyPolicy,
    options: &ExportOptions,
    input: &EntryInput,
    activity: &ActivityInput,
) -> v1::ExportDocument {
    let mut document = build_export_with_entries(days, tz, records, policy, options, input);
    document.schema_version = v1::SCHEMA_VERSION_1_2.to_owned();
    document.privacy.development_activity = Some(v1::DevelopmentActivityDetail::Details);

    // Approved entries in the file, and the uids each links.
    let exported: BTreeSet<i64> = document
        .days
        .iter()
        .filter_map(|d| d.entries.as_ref())
        .flat_map(|e| e.approved.iter().map(|a| a.id))
        .collect();
    let mut entries_of: HashMap<&EvidenceUid, BTreeSet<i64>> = HashMap::new();
    for allocation in &input.allocations {
        if exported.contains(&allocation.id.0) {
            for uid in &allocation.evidence {
                entries_of.entry(uid).or_default().insert(allocation.id.0);
            }
        }
    }

    let change_requests: HashMap<&EvidenceUid, &ChangeRequestAttributes> = activity
        .change_requests
        .iter()
        .chain(activity.events.iter().map(|e| &e.revision))
        .filter_map(|r| match r.attributes() {
            EvidenceAttributes::ChangeRequest(a) => Some((r.item().uid(), a)),
            _ => None,
        })
        .collect();

    // Repositories an event in the file uses, numbered in the input's order.
    let dates: BTreeSet<NaiveDate> = document.days.iter().map(|d| d.date).collect();
    let in_file: Vec<&ActivityEventInput> = activity
        .events
        .iter()
        .filter(|e| dates.contains(&e.date))
        .collect();
    let used: BTreeSet<&RepositoryRef> = in_file
        .iter()
        .filter_map(|e| e.repository.as_ref())
        .collect();
    let mut repository_ids: HashMap<&RepositoryRef, String> = HashMap::new();
    let mut repositories = Vec::new();
    for input in &activity.repositories {
        if !used.contains(&input.repository) || repository_ids.contains_key(&input.repository) {
            continue;
        }
        let id = format!("r{}", repositories.len() + 1);
        repository_ids.insert(&input.repository, id.clone());
        repositories.push(repository(id, input));
    }

    // Events, numbered in file order; each day's in time order.
    let mut by_day: BTreeMap<NaiveDate, Vec<&ActivityEventInput>> = BTreeMap::new();
    for event in in_file {
        by_day.entry(event.date).or_default().push(event);
    }
    let mut activity_ids: HashMap<i64, Vec<String>> = HashMap::new();
    let mut keys_of: HashMap<String, Vec<String>> = HashMap::new();
    let mut used_projects: BTreeSet<ProjectId> = BTreeSet::new();
    let mut next = 1;
    for day in &mut document.days {
        let mut events = by_day.remove(&day.date).unwrap_or_default();
        events.sort_by_key(|e| e.revision.occurred_at());
        let mut out = Vec::with_capacity(events.len());
        for event in events {
            let id = format!("e{next}");
            next += 1;
            let uid = event.revision.item().uid();
            let entry_ids: Vec<i64> = entries_of
                .get(uid)
                .map(|ids| ids.iter().copied().collect())
                .unwrap_or_default();
            for entry in &entry_ids {
                activity_ids.entry(*entry).or_default().push(id.clone());
            }
            used_projects.extend(event.project);
            let repository_id = event
                .repository
                .as_ref()
                .and_then(|r| repository_ids.get(r).cloned());
            let written = activity_event(id, event, repository_id, &change_requests, entry_ids);
            keys_of.insert(written.id.clone(), written.ticket_keys.clone());
            out.push(written);
        }
        day.activity = Some(out);
    }
    // After every day is numbered: an entry late on one day can link an event just
    // after midnight.
    for entries in document.days.iter_mut().filter_map(|d| d.entries.as_mut()) {
        for entry in &mut entries.approved {
            let ids = activity_ids.remove(&entry.id).unwrap_or_default();
            entry.ticket_keys = Some(ticket_keys(
                ids.iter()
                    .filter_map(|id| keys_of.get(id))
                    .flatten()
                    .map(String::as_str),
            ));
            entry.activity_ids = Some(ids);
        }
    }

    // Projects of entries, events and repositories.
    used_projects.extend(
        activity
            .repositories
            .iter()
            .filter(|r| repository_ids.contains_key(&r.repository))
            .filter_map(|r| r.project),
    );
    let already: BTreeSet<i64> = document.projects.iter().flatten().map(|p| p.id).collect();
    let projects = document.projects.get_or_insert_with(Vec::new);
    for project in &input.projects {
        if used_projects.contains(&project.id) && !already.contains(&project.id.0) {
            projects.push(v1::Project {
                id: project.id.0,
                name: project.name.clone(),
                archived: project.archived,
            });
        }
    }
    projects.sort_by_key(|p| p.id);
    projects.dedup_by_key(|p| p.id);
    document.repositories = Some(repositories);
    document
}

fn repository(id: String, input: &RepositoryInput) -> v1::Repository {
    let (provider, path) = match &input.repository {
        RepositoryRef::Remote(key) => (
            input.provider.map(|p| match p {
                HostedProvider::GitHub => v1::RepositoryProvider::Github,
                HostedProvider::GitLab => v1::RepositoryProvider::Gitlab,
            }),
            Some(key.path().to_owned()),
        ),
        // A clone without remotes is known only by its folder, which is never written.
        RepositoryRef::LocalOnly(_) => (None, None),
    };
    v1::Repository {
        id,
        provider,
        path,
        project_id: input.project.map(|p| p.0),
    }
}

fn activity_event(
    id: String,
    event: &ActivityEventInput,
    repository_id: Option<String>,
    change_requests: &HashMap<&EvidenceUid, &ChangeRequestAttributes>,
    entry_ids: Vec<i64>,
) -> v1::ActivityEvent {
    let revision = &event.revision;
    let kind = revision.item().kind();
    let mut out = v1::ActivityEvent {
        id,
        kind: kind.as_str().to_owned(),
        repository_id,
        occurred_at: revision.occurred_at(),
        action: v1::ActivityAction::Opened,
        number: None,
        title: None,
        state: None,
        source_branch: None,
        target_branch: None,
        short_sha: None,
        lines_added: None,
        lines_removed: None,
        ticket_keys: Vec::new(),
        project_id: event.project.map(|p| p.0),
        entry_ids,
    };
    let request = |uid: &EvidenceUid| change_requests.get(uid).copied();
    let request = match revision.attributes() {
        EvidenceAttributes::Commit(commit) => {
            out.action = v1::ActivityAction::Committed;
            out.title = Some(commit.subject().to_owned());
            if kind == EvidenceKind::Commit {
                out.short_sha = Some(
                    revision
                        .item()
                        .external_id()
                        .chars()
                        .take(SHORT_SHA_LEN)
                        .collect(),
                );
            }
            let known = |f: fn(&worklog_evidence::FileChange) -> Option<u32>| {
                let lines: Vec<u64> = commit
                    .files()
                    .iter()
                    .filter_map(|c| f(c).map(u64::from))
                    .collect();
                (!lines.is_empty()).then(|| lines.iter().sum())
            };
            out.lines_added = known(|c| c.lines_added);
            out.lines_removed = known(|c| c.lines_removed);
            None
        }
        EvidenceAttributes::ChangeRequest(attributes) => {
            out.action = v1::ActivityAction::Opened;
            Some(attributes)
        }
        EvidenceAttributes::Review(review) => {
            out.action = match review.review.state() {
                SubmittedReviewState::Approved => v1::ActivityAction::Approved,
                SubmittedReviewState::ChangesRequested
                | SubmittedReviewState::Commented
                | SubmittedReviewState::Dismissed => v1::ActivityAction::Reviewed,
            };
            request(&review.change_request)
        }
        EvidenceAttributes::Approval(approval) => {
            out.action = if kind == EvidenceKind::Unapproval {
                v1::ActivityAction::Unapproved
            } else {
                v1::ActivityAction::Approved
            };
            request(&approval.change_request)
        }
        EvidenceAttributes::ReviewComment(comment) => {
            out.action = v1::ActivityAction::Commented;
            request(&comment.change_request)
        }
        EvidenceAttributes::ReviewRequest(asked) => {
            out.action = match asked.action {
                ReviewRequestAction::Requested => v1::ActivityAction::ReviewRequested,
                ReviewRequestAction::Removed => v1::ActivityAction::ReviewRequestRemoved,
            };
            request(&asked.change_request)
        }
    };
    if let Some(request) = request {
        out.number = Some(request.number);
        out.title = Some(request.title.clone());
        out.state = Some(request.state.as_str().to_owned());
        out.source_branch = Some(request.source_branch.clone());
        out.target_branch = Some(request.target_branch.clone());
    }
    out.ticket_keys = ticket_keys(
        out.title
            .as_deref()
            .into_iter()
            .chain(out.source_branch.as_deref()),
    );
    out
}
