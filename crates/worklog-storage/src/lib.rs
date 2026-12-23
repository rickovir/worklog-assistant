//! SQLite persistence for Worklog Assistant.
//!
//! Every process (desktop app, future MCP server) opens its own [`SqliteStore`]
//! connections. Cross-process safety comes from SQLite itself: WAL journal mode,
//! `busy_timeout`, `BEGIN IMMEDIATE` write transactions, short transactions, bounded
//! retries on `SQLITE_BUSY`, and a partial unique index that allows only one active
//! tracking session across all processes. See `docs/adr/0003-sqlite-concurrency.md`.
#![forbid(unsafe_code)]

mod allocations;
mod backup;
mod category_rules;
mod claude_settings;
mod connection;
mod connections;
mod convert;
mod day_decisions;
mod day_review;
mod evidence;
mod export_activity;
mod export_entries;
mod git_collector;
mod jira;
mod jira_worklogs;
mod migrations;
mod private_storage;
mod projects;
mod reporting;
mod source_repositories;
mod store;
mod tray_hint;
mod window_context;

#[cfg(test)]
mod allocation_tests;
#[cfg(test)]
mod category_rule_tests;
#[cfg(test)]
mod connection_tests;
#[cfg(test)]
mod day_decision_tests;
#[cfg(test)]
mod day_review_tests;
#[cfg(test)]
mod evidence_tests;
#[cfg(test)]
mod export_entries_tests;
#[cfg(test)]
mod git_collector_tests;
#[cfg(test)]
mod jira_tests;
#[cfg(test)]
mod jira_worklog_tests;
#[cfg(test)]
mod migration_tests;
#[cfg(test)]
mod project_tests;
#[cfg(test)]
mod source_repository_tests;
#[cfg(test)]
mod window_context_tests;

pub use allocations::{
    AllocationEdit, AllocationError, AllocationEvent, AllocationSource, NewAllocation, Split,
};
pub use backup::BackupError;
pub use category_rules::CategoryRuleStoreError;
pub use claude_settings::ClaudeSettings;
pub use connection::{OpenMode, StoreOptions};
pub use day_decisions::{EntryFields, ReviewDay};
pub use day_review::DayReviewData;
pub use evidence::{
    EvidenceObservation, EvidenceSource, EvidenceSourceId, LocalCloneRowId, NewEvidenceSource,
    PurgeSummary, RecordOutcome, RemoteRepositoryId, StoredEvidence, StoredLocalClone,
    StoredRemoteRepository, SyncRun,
};
pub use export_activity::{ActivityEvent, ActivityRepository, DevelopmentActivity};
pub use export_entries::{EntriesSnapshot, EntryProject};
pub use git_collector::{
    ConfiguredPath, GitRepositoryState, GitRepositoryStatus, HeadState, StoredGitIdentity,
};
pub use jira::{
    JiraAuthKind, JiraConnection, JiraConnectionError, JiraConnectionId, JiraToken,
    NewJiraConnection,
};
pub use jira_worklogs::{
    JiraEntryMark, JiraWorklog, JiraWorklogEntry, JiraWorklogError, JiraWorklogId,
    JiraWorklogOutcome, JiraWorklogState, NewJiraWorklog, SavedJiraWorklog,
};
pub use migrations::{SCHEMA_VERSION, V1_TABLES};
pub use private_storage::{database_files, is_private_database, is_private_file};
pub use projects::{
    KnownClone, KnownRepository, MappingConflict, ProjectAliasId, ProjectDeletion, ProjectError,
    ProjectEvidenceCounts, StoredProject, StoredProjectAlias,
};
pub use source_repositories::{SourceRepository, SourceRepositoryStatus};
pub use store::SqliteStore;
pub use window_context::ResolvedActivity;
