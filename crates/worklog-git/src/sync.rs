//! One local Git sync: discover, inspect, collect, store (ADR-0013).
//!
//! - One sync run of the (single) local Git source covers every repository.
//! - A repository that cannot be read or fails is recorded with an actionable error and
//!   the others continue; the run is then `partial`.
//! - Per clone, a cursor holds the tips collected last time, the clone's row id and a
//!   fingerprint of your enabled identities and body setting. Changing any of them, or
//!   forgetting and re-finding the clone, starts that clone over from scratch; storage
//!   deduplicates what was already stored.
//! - The cursor moves only after every commit of the clone is stored, so an interrupted
//!   sync is repeated, never skipped.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use worklog_evidence::{
    Actor, CloneSighting, CommitAttributes, CommitSha, EvidenceAttributes, EvidenceItem,
    EvidenceRevision, IdentitySet, LocalCloneId, Provider, RetentionSettings, RevisionDraft,
    RevisionOutcome, SyncRunId, SyncRunStatus,
};
use worklog_storage::{
    EvidenceSourceId, GitRepositoryState, GitRepositoryStatus, NewEvidenceSource, RecordOutcome,
    SqliteStore,
};

use crate::collect::{CollectedCommit, collect};
use crate::discovery::{ScanOptions, has_git_entry, scan};
use crate::error::{GitError, SyncError};
use crate::inspect::{self, Location, Repository};
use crate::runner::Git;

const CURSOR_VERSION: u32 = 1;

/// What one sync did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitSyncReport {
    /// The sync run.
    pub run: SyncRunId,
    /// `ok`, or `partial` when a repository could not be collected.
    pub status: SyncRunStatus,
    /// Every repository found (or registered) in this sync, with its outcome.
    pub repositories: Vec<GitRepositoryStatus>,
    /// Your commits found.
    pub commits_found: usize,
    /// New commit revisions stored.
    pub revisions_added: usize,
    /// Commits walked, yours and others'.
    pub commits_walked: usize,
    /// The folder limit stopped the scan early.
    pub scan_truncated: bool,
    /// Symbolic links and junctions not followed.
    pub links_skipped: usize,
    /// Scan roots that do not exist.
    pub missing_roots: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Cursor {
    version: u32,
    clone_row: i64,
    fingerprint: String,
    tips: BTreeSet<CommitSha>,
}

fn cursor_scope(clone: &LocalCloneId) -> String {
    format!("clone:{}", clone.as_str())
}

/// Identifies what decides which commits and content are collected.
fn fingerprint(identities: &IdentitySet, retention: &RetentionSettings) -> String {
    let enabled: BTreeSet<&str> = identities
        .identities()
        .iter()
        .filter(|identity| identity.enabled)
        .map(|identity| identity.email.as_str())
        .collect();
    let mut hasher = Sha256::new();
    for email in enabled {
        hasher.update(email.as_bytes());
        hasher.update(b"\n");
    }
    hasher.update(if retention.store_own_bodies {
        b"bodies:on".as_slice()
    } else {
        b"bodies:off".as_slice()
    });
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The local Git source, created on first use.
///
/// # Errors
/// [`worklog_core::StoreError`] on backend failure.
pub fn local_git_source(
    store: &mut SqliteStore,
    at: DateTime<Utc>,
) -> Result<EvidenceSourceId, worklog_core::StoreError> {
    if let Some(source) = store
        .evidence_sources()?
        .into_iter()
        .find(|source| source.provider == Provider::LocalGit)
    {
        return Ok(source.id);
    }
    store.add_evidence_source(&NewEvidenceSource::local_git(), at)
}

fn failure(path: &Path, err: &GitError, at: DateTime<Utc>) -> GitRepositoryStatus {
    GitRepositoryStatus {
        path: path.to_string_lossy().into_owned(),
        clone: None,
        state: if err.is_unreadable() {
            GitRepositoryState::Unreadable
        } else {
            GitRepositoryState::Failed
        },
        error_code: Some(err.code().to_owned()),
        error_detail: Some(err.to_string()),
        head: None,
        worktree_count: 0,
        commits_added: 0,
        last_sync_at: at,
        last_ok_at: None,
    }
}

fn path_problem(path: &Path, code: &str, detail: &str, at: DateTime<Utc>) -> GitRepositoryStatus {
    GitRepositoryStatus {
        path: path.to_string_lossy().into_owned(),
        clone: None,
        state: GitRepositoryState::Unreadable,
        error_code: Some(code.to_owned()),
        error_detail: Some(detail.to_owned()),
        head: None,
        worktree_count: 0,
        commits_added: 0,
        last_sync_at: at,
        last_ok_at: None,
    }
}

fn key(path: &Path) -> String {
    LocalCloneId::from_worktree_path(&path.to_string_lossy())
        .map(|id| id.as_str().to_owned())
        .unwrap_or_default()
}

/// Runs one sync of every scan root and registered repository.
///
/// # Errors
/// [`SyncError::Store`] when the database fails (the run is marked failed when
/// possible). Git failures of single repositories are not errors: they are recorded on
/// the repository and make the run `partial`.
pub fn sync_local_git(
    store: &mut SqliteStore,
    git: &Git,
    scan_options: &ScanOptions,
    at: DateTime<Utc>,
) -> Result<GitSyncReport, SyncError> {
    let source = local_git_source(store, at)?;
    let run = store.start_sync_run(source, at)?;
    match sync_in_run(store, git, scan_options, source, run, at) {
        Ok(report) => {
            let code = (report.status == SyncRunStatus::Partial).then_some("repositories_failed");
            store.finish_sync_run(run, report.status, at, code)?;
            Ok(report)
        }
        Err(err) => {
            let code = match &err {
                SyncError::Git(git) => git.code(),
                SyncError::Store(_) => "database_failed",
            };
            if let Err(finish) = store.finish_sync_run(run, SyncRunStatus::Failed, at, Some(code)) {
                tracing::warn!(error = %finish, "could not mark the Git sync run failed");
            }
            Err(err)
        }
    }
}

fn sync_in_run(
    store: &mut SqliteStore,
    git: &Git,
    scan_options: &ScanOptions,
    source: EvidenceSourceId,
    run: SyncRunId,
    at: DateTime<Utc>,
) -> Result<GitSyncReport, SyncError> {
    let mut statuses: Vec<GitRepositoryStatus> = Vec::new();

    // 1. Folders: scan roots plus repositories registered by hand.
    let roots: Vec<PathBuf> = store
        .git_scan_roots()?
        .into_iter()
        .map(|root| PathBuf::from(root.path))
        .collect();
    let scanned = scan(&roots, scan_options);
    let mut candidates: BTreeMap<String, PathBuf> = BTreeMap::new();
    for candidate in &scanned.candidates {
        candidates
            .entry(key(candidate))
            .or_insert_with(|| candidate.clone());
    }
    for manual in store.manual_git_repositories()? {
        let path = PathBuf::from(&manual.path);
        if !path.is_dir() {
            statuses.push(path_problem(
                &path,
                "path_not_found",
                "The folder does not exist or cannot be opened. Reconnect the drive, or \
                 remove the repository from the list.",
                at,
            ));
        } else if !has_git_entry(&path) {
            statuses.push(path_problem(
                &path,
                "not_a_repository",
                "This folder has no .git entry. Choose the repository's top folder (the \
                 one that contains .git).",
                at,
            ));
        } else {
            candidates.entry(key(&path)).or_insert(path);
        }
    }

    // 2. Repositories: worktrees of one repository share a common Git directory and are
    //    collected once, from the main worktree's point of view.
    let mut locations: BTreeMap<String, Location> = BTreeMap::new();
    for folder in candidates.values() {
        match inspect::locate(git, folder) {
            Ok(location) => {
                // Keep the main worktree's view when both it and a linked worktree
                // were found.
                let entry = locations.entry(key(&location.common_dir));
                match entry {
                    std::collections::btree_map::Entry::Vacant(slot) => {
                        slot.insert(location);
                    }
                    std::collections::btree_map::Entry::Occupied(mut slot) => {
                        if location.is_main() && !slot.get().is_main() {
                            slot.insert(location);
                        }
                    }
                }
            }
            Err(err) => {
                tracing::info!(code = err.code(), "repository folder not readable");
                statuses.push(failure(folder, &err, at));
            }
        }
    }
    let mut repositories: Vec<Repository> = Vec::new();
    for location in locations.values() {
        match inspect::inspect(git, location) {
            Ok(repository) => repositories.push(repository),
            Err(err) => statuses.push(failure(&location.toplevel, &err, at)),
        }
    }

    // 3. Identities: global, then every repository's own. They are stored before any
    //    commit is attributed, so a repository's identity counts everywhere.
    let mut discovered = inspect::global_identities(git)?;
    for repository in &repositories {
        match inspect::repository_identities(
            git,
            Path::new(repository.path()),
            repository.clone.id(),
        ) {
            Ok(found) => discovered.extend(found),
            Err(err) => tracing::info!(code = err.code(), "repository identities not readable"),
        }
    }
    store.add_git_identities(&discovered, at)?;
    let identities = store.git_identity_set()?;
    let retention = store.retention_settings()?;
    let fingerprint = fingerprint(&identities, &retention);

    // 4. Commits.
    let mut report = GitSyncReport {
        run,
        status: SyncRunStatus::Ok,
        repositories: Vec::new(),
        commits_found: 0,
        revisions_added: 0,
        commits_walked: 0,
        scan_truncated: scanned.truncated,
        links_skipped: scanned.links_skipped,
        missing_roots: scanned
            .missing_roots
            .iter()
            .map(|root| root.to_string_lossy().into_owned())
            .collect(),
    };
    for repository in &repositories {
        let status = sync_repository(
            store,
            git,
            source,
            run,
            repository,
            &identities,
            &retention,
            &fingerprint,
            at,
            &mut report,
        )?;
        statuses.push(status);
    }

    // 5. Status, and repositories no longer found.
    let found: Vec<String> = statuses.iter().map(|status| status.path.clone()).collect();
    for status in &statuses {
        store.record_git_repository_status(status)?;
    }
    store.mark_missing_git_repositories(&found, at)?;
    if statuses.iter().any(|status| status.error_code.is_some()) {
        report.status = SyncRunStatus::Partial;
    }
    report.repositories = statuses;
    Ok(report)
}

#[allow(
    clippy::too_many_arguments,
    reason = "one call site; a struct adds nothing"
)]
fn sync_repository(
    store: &mut SqliteStore,
    git: &Git,
    source: EvidenceSourceId,
    run: SyncRunId,
    repository: &Repository,
    identities: &IdentitySet,
    retention: &RetentionSettings,
    fingerprint: &str,
    at: DateTime<Utc>,
    report: &mut GitSyncReport,
) -> Result<GitRepositoryStatus, SyncError> {
    let clone = &repository.clone;
    let folder = Path::new(repository.path());
    let row = store.upsert_local_clone(clone, at)?;
    let excluded = store
        .local_clone(clone.id())?
        .is_some_and(|stored| stored.excluded);
    let mut status = GitRepositoryStatus {
        path: repository.path().to_owned(),
        clone: Some(clone.id().clone()),
        state: GitRepositoryState::Ok,
        error_code: None,
        error_detail: None,
        head: repository.head().cloned(),
        worktree_count: u32::try_from(repository.worktrees.len()).unwrap_or(u32::MAX),
        commits_added: 0,
        last_sync_at: at,
        last_ok_at: None,
    };
    if excluded {
        // Never collected: not even Git's commit list is read.
        status.state = GitRepositoryState::Excluded;
        return Ok(status);
    }

    let scope = cursor_scope(clone.id());
    let known_tips = store
        .sync_cursor(source, &scope)?
        .and_then(|text| serde_json::from_str::<Cursor>(&text).ok())
        .filter(|cursor| {
            cursor.version == CURSOR_VERSION
                && cursor.clone_row == row.0
                && cursor.fingerprint == fingerprint
        })
        .map(|cursor| cursor.tips)
        .unwrap_or_default();

    let collected = match collect(git, folder, identities, retention, &known_tips) {
        Ok(collected) => collected,
        Err(err) => {
            let mut failed = failure(folder, &err, at);
            failed.clone = status.clone;
            failed.head = status.head;
            failed.worktree_count = status.worktree_count;
            return Ok(failed);
        }
    };
    report.commits_walked += collected.walked;
    report.commits_found += collected.commits.len();

    let mut added = 0_u64;
    for commit in &collected.commits {
        let Some(revision) = revision(identities, commit) else {
            let err = GitError::UnexpectedOutput { what: "commit" };
            let mut failed = failure(folder, &err, at);
            failed.clone = status.clone;
            failed.head = status.head;
            failed.worktree_count = status.worktree_count;
            return Ok(failed);
        };
        let sighting = CloneSighting {
            commit: commit.sha.clone(),
            clone: clone.id().clone(),
            ref_name: commit.reached_from.clone(),
            seen_at: at,
        };
        if let RecordOutcome::Recorded(outcome) =
            store.record_commit(source, run, &revision, &sighting)?
            && matches!(
                outcome,
                RevisionOutcome::NewItem | RevisionOutcome::NewRevision
            )
        {
            added += 1;
        }
    }
    report.revisions_added += usize::try_from(added).unwrap_or(usize::MAX);

    let cursor = Cursor {
        version: CURSOR_VERSION,
        clone_row: row.0,
        fingerprint: fingerprint.to_owned(),
        tips: collected.tips,
    };
    let text = serde_json::to_string(&cursor)
        .map_err(|_| GitError::UnexpectedOutput { what: "cursor" })?;
    store.set_sync_cursor(source, &scope, &text, at)?;
    status.commits_added = added;
    Ok(status)
}

/// The revision of one of your commits. `None` only if the facts break an evidence
/// invariant (which the collector's own filtering should make impossible).
fn revision(identities: &IdentitySet, commit: &CollectedCommit) -> Option<EvidenceRevision> {
    let attributes = CommitAttributes::from_facts(identities, commit.facts.clone()).ok()?;
    EvidenceRevision::new(
        EvidenceItem::commit(&commit.sha),
        RevisionDraft {
            // The author time; the committer time stays a separate instant inside the
            // attributes. Neither is ever turned into a duration.
            occurred_at: attributes.authored_at(),
            repository: None,
            url: None,
            actor: Actor::Me,
            attributes: EvidenceAttributes::Commit(attributes),
        },
    )
    .ok()
}

/// Excludes a repository's clone: its commits no other source observes are deleted, and
/// it is never collected again (ADR-0010). Its cursor is cleared.
///
/// # Errors
/// [`worklog_core::StoreError`] on backend failure.
pub fn exclude_repository(
    store: &mut SqliteStore,
    clone: &LocalCloneId,
    at: DateTime<Utc>,
) -> Result<worklog_storage::PurgeSummary, worklog_core::StoreError> {
    let summary = store.exclude_local_clone(clone)?;
    clear_cursor(store, clone, at)?;
    Ok(summary)
}

/// Forgets a repository's clone: the same purge, then the clone, its status and cursor
/// are removed. It is collected again if found again.
///
/// # Errors
/// [`worklog_core::StoreError`] on backend failure.
pub fn forget_repository(
    store: &mut SqliteStore,
    clone: &LocalCloneId,
    at: DateTime<Utc>,
) -> Result<worklog_storage::PurgeSummary, worklog_core::StoreError> {
    let path = store
        .local_clone(clone)?
        .map(|stored| stored.clone.worktree_path().to_owned());
    let summary = store.forget_local_clone(clone)?;
    clear_cursor(store, clone, at)?;
    if let Some(path) = path {
        store.remove_git_repository_status(&path)?;
    }
    Ok(summary)
}

fn clear_cursor(
    store: &mut SqliteStore,
    clone: &LocalCloneId,
    at: DateTime<Utc>,
) -> Result<(), worklog_core::StoreError> {
    let source = local_git_source(store, at)?;
    // An empty cursor means "collect from scratch"; the row id check covers the rest.
    store.set_sync_cursor(source, &cursor_scope(clone), "{}", at)
}
