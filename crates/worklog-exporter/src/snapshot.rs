//! From the database to an export document: one read snapshot of `worklog-storage`,
//! built into schema 1.0, 1.1 or 1.2 (Stage 11.1, decision F of the MCP server
//! proposal). The desktop export and the MCP server both call [`document_from_store`],
//! so they write the same document for the same data.
//!
//! `worklog-storage` never depends on this crate: it returns its own snapshot types,
//! and the functions here move their fields into the exporter's inputs.

use chrono::TimeZone;
use worklog_core::{DayRecords, PrivacyPolicy, StoreError};
use worklog_storage::{DevelopmentActivity, EntriesSnapshot, SqliteStore};

use crate::activity::{
    ActivityEventInput, ActivityInput, RepositoryInput, build_export_with_activity,
};
use crate::build::{ExportOptions, build_export};
use crate::entries::{EntryInput, ProjectInfo, build_export_with_entries};
use crate::offsets::{EntryOffsets, entry_offsets};
use crate::range::ExportDays;
use crate::v1;

/// What an export document holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Contents {
    /// Recorded activity only (schema 1.0).
    Records,
    /// With your approved entries (schema 1.1, ADR-0019).
    Entries,
    /// With your approved entries and development activity (schema 1.2, ADR-0020).
    EntriesAndActivity,
}

impl Contents {
    /// The contents for the two export switches. Development activity is written only
    /// with entries, because its events link to them.
    #[must_use]
    pub const fn from_flags(include_entries: bool, include_activity: bool) -> Self {
        match (include_entries, include_activity) {
            (false, _) => Self::Records,
            (true, false) => Self::Entries,
            (true, true) => Self::EntriesAndActivity,
        }
    }
}

/// Reads `days` from `store` in one snapshot and builds the export document: schema
/// 1.0 exactly as [`build_export`] for [`Contents::Records`], 1.1 with your approved
/// entries, or 1.2 with your development activity too. Only the activity's own read is
/// skipped for 1.0 and 1.1, so their output never depends on evidence.
///
/// # Errors
/// [`StoreError`] when the snapshot cannot be read.
pub fn document_from_store<Tz: TimeZone>(
    store: &SqliteStore,
    days: &ExportDays,
    tz: &Tz,
    options: &ExportOptions,
    contents: Contents,
) -> Result<v1::ExportDocument, StoreError> {
    match contents {
        Contents::Records => {
            let snapshot = store.export_snapshot(days.start(), days.end())?;
            Ok(build_export(
                days,
                tz,
                &snapshot.records,
                &snapshot.policy,
                options,
            ))
        }
        Contents::Entries => {
            let (records, policy, input, _) = entry_input(store.entries_snapshot(days.windows())?);
            Ok(build_export_with_entries(
                days, tz, &records, &policy, options, &input,
            ))
        }
        Contents::EntriesAndActivity => {
            let (document, _) = document_with_offsets_from_store(store, days, tz, options)?;
            Ok(document)
        }
    }
}

/// The [`Contents::EntriesAndActivity`] document of [`document_from_store`], and the UTC
/// offset of each approved entry in it ([`entry_offsets`]), from the same snapshot. The
/// offsets are not in the file format; drafting Jira worklogs needs them (Stage 13.3).
///
/// # Errors
/// [`StoreError`] when the snapshot cannot be read.
pub fn document_with_offsets_from_store<Tz: TimeZone>(
    store: &SqliteStore,
    days: &ExportDays,
    tz: &Tz,
    options: &ExportOptions,
) -> Result<(v1::ExportDocument, EntryOffsets), StoreError> {
    let snapshot = store.entries_snapshot_with_activity(days.windows())?;
    let (records, policy, input, activity) = entry_input(snapshot);
    let offsets = entry_offsets(&input.allocations, tz, options.time_zone_name.as_deref());
    let document = build_export_with_activity(
        days,
        tz,
        &records,
        &policy,
        options,
        &input,
        &activity.unwrap_or_default(),
    );
    Ok((document, offsets))
}

/// Moves an entries snapshot into the exporter's input: the records and policy, your
/// decisions with their change codes, linked kinds and projects, and your development
/// activity when it was read.
#[must_use]
pub fn entry_input(
    snapshot: EntriesSnapshot,
) -> (DayRecords, PrivacyPolicy, EntryInput, Option<ActivityInput>) {
    let EntriesSnapshot {
        records,
        policy,
        allocations,
        changes,
        evidence_kinds,
        projects,
        activity,
    } = snapshot;
    let input = EntryInput {
        allocations,
        changes,
        evidence_kinds,
        projects: projects
            .into_iter()
            .map(|p| ProjectInfo {
                id: p.id,
                name: p.name,
                archived: p.archived,
            })
            .collect(),
    };
    (records, policy, input, activity.map(activity_input))
}

/// Moves your development activity into the exporter's input.
#[must_use]
pub fn activity_input(activity: DevelopmentActivity) -> ActivityInput {
    let DevelopmentActivity {
        events,
        repositories,
        change_requests,
    } = activity;
    ActivityInput {
        events: events
            .into_iter()
            .map(|e| ActivityEventInput {
                date: e.date,
                revision: e.revision,
                project: e.project,
                repository: e.repository,
            })
            .collect(),
        repositories: repositories
            .into_iter()
            .map(|r| RepositoryInput {
                repository: r.repository,
                provider: r.provider,
                project: r.project,
            })
            .collect(),
        change_requests,
    }
}
