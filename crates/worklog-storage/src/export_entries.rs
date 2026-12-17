//! The read behind an export with your approved entries (schema 1.1, ADR-0019, Stage
//! 10.2): the records of the range, your decisions dated in it, what changed since you
//! decided, the kinds of the events they link and your projects, all from **one** read
//! transaction. Nothing is written; on an [`crate::OpenMode::ReadOnly`] connection
//! nothing can be.
//!
//! The change codes are computed here, exactly as the Day review computes them for the
//! decision's `local_date` ([`worklog_correlation::SliceReader::changes`] over that
//! day's inputs). This crate does not depend on `worklog-exporter`: the caller moves the
//! fields into `worklog_exporter::EntryInput` (they have the same names and types; a
//! project becomes a `ProjectInfo`).

use std::collections::{BTreeSet, HashMap};

use chrono::{NaiveDate, TimeDelta};
use rusqlite::Connection;
use worklog_core::{DayRecords, DayWindow, PrivacyPolicy, StoreError};
use worklog_correlation::{
    Allocation, AllocationChange, AllocationId, EVIDENCE_WINDOW_AFTER, EvidenceMarker, ReviewInput,
    SliceReader, build_day_ledger,
};
use worklog_evidence::{EvidenceKind, EvidenceUid, ProjectId};

use crate::allocations::allocations_dated_in;
use crate::category_rules::rules;
use crate::day_review::contexts_of;
use crate::evidence::evidence_kinds_in;
use crate::export_activity::DevelopmentActivity;
use crate::projects::projects_in;
use crate::reporting::{record_snapshot_in, records_in};
use crate::store::SqliteStore;

/// Gap threshold of the ledger built to read slices. [`SliceReader`] does not read the
/// ledger, so the value does not change any change code.
const LEDGER_GAP: TimeDelta = TimeDelta::minutes(5);

/// A project as an export names it: no description, aliases or repositories.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryProject {
    /// Project id.
    pub id: ProjectId,
    /// Name.
    pub name: String,
    /// Whether it is archived.
    pub archived: bool,
}

/// Everything an export with entries reads, from one read transaction.
#[derive(Debug, Clone)]
pub struct EntriesSnapshot {
    /// Sessions, privacy-filtered activities and idle periods overlapping the whole range
    /// (as [`SqliteStore::export_snapshot`] returns them).
    pub records: DayRecords,
    /// The policy applied to `records.activities`.
    pub policy: PrivacyPolicy,
    /// Your decisions whose `local_date` is one of the days, any status, by date and id.
    pub allocations: Vec<Allocation>,
    /// What changed since you decided, for every allocation in `allocations` (empty when
    /// nothing did), as the Day review of its `local_date` reports it now.
    pub changes: HashMap<AllocationId, Vec<AllocationChange>>,
    /// The kind of every event the allocations link, when it can still be read.
    pub evidence_kinds: HashMap<EvidenceUid, EvidenceKind>,
    /// Every project, active and archived, by name (the exporter writes only those an
    /// exported entry uses).
    pub projects: Vec<EntryProject>,
    /// Your events of the days and the repositories they use (schema 1.2), when asked
    /// for with [`SqliteStore::entries_snapshot_with_activity`]; `None` otherwise.
    pub activity: Option<DevelopmentActivity>,
}

impl SqliteStore {
    /// Reads an export's records and your decisions for `days` (the resolved day
    /// windows of the export, in order) in one read transaction, so the entries,
    /// their change codes and the records all describe the same state while other
    /// connections write.
    ///
    /// Evidence that cannot be read does not fail the read: the change codes then say
    /// so (`evidenceUnavailable`), as in the Day review, and linked kinds are left out.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure of the rows, rules, decisions or projects.
    pub fn entries_snapshot(&self, days: &[DayWindow]) -> Result<EntriesSnapshot, StoreError> {
        self.entries_snapshot_with(days, Activity::Without, || {})
    }

    /// [`Self::entries_snapshot`] with your development activity of `days` (schema 1.2,
    /// Stage 12): your own events whose `occurred_at` falls in one of the days, as
    /// current revisions, and the repositories they use, read in the same transaction.
    /// Other people's events and events of excluded repositories are never returned.
    ///
    /// # Errors
    /// As [`Self::entries_snapshot`], and [`StoreError`] when the events cannot be read:
    /// unlike the linked kinds, a file that claims to list your activity must not
    /// silently leave it out.
    pub fn entries_snapshot_with_activity(
        &self,
        days: &[DayWindow],
    ) -> Result<EntriesSnapshot, StoreError> {
        self.entries_snapshot_with(days, Activity::With, || {})
    }

    /// [`Self::entries_snapshot`], running `between` after the records are read and
    /// before anything else is (tests write from another connection there).
    pub(crate) fn entries_snapshot_with(
        &self,
        days: &[DayWindow],
        activity: Activity,
        between: impl FnOnce(),
    ) -> Result<EntriesSnapshot, StoreError> {
        self.read_snapshot(|conn| {
            let (start, end) = match (days.first(), days.last()) {
                (Some(first), Some(last)) => (first.start, last.end.max(first.start)),
                _ => {
                    let now = chrono::DateTime::UNIX_EPOCH;
                    (now, now)
                }
            };
            let range = record_snapshot_in(conn, start, end)?;
            between();
            let dates: BTreeSet<NaiveDate> = days.iter().map(|d| d.date).collect();
            let allocations = match (dates.first(), dates.last()) {
                (Some(&first), Some(&last)) => allocations_dated_in(conn, first, last)?
                    .into_iter()
                    .filter(|a| dates.contains(&a.local_date))
                    .collect(),
                _ => Vec::new(),
            };
            let changes = self.changes_in(conn, days, &range.policy, &allocations)?;
            let evidence_kinds = linked_kinds(conn, &allocations, changes.markers.as_deref());
            let projects = projects_in(conn)?
                .into_iter()
                .map(|p| EntryProject {
                    id: p.id,
                    name: p.name,
                    archived: p.archived_at.is_some(),
                })
                .collect();
            let activity = match activity {
                Activity::With => Some(self.development_activity_in(conn, days)?),
                Activity::Without => None,
            };
            Ok(EntriesSnapshot {
                records: range.records,
                policy: range.policy,
                allocations,
                changes: changes.changes,
                evidence_kinds,
                projects,
                activity,
            })
        })
    }

    /// The change codes of `allocations`, each read against the Day review inputs of its
    /// `local_date`: the rows overlapping that day, their window contexts, the category
    /// rules and your evidence from the day's start to [`EVIDENCE_WINDOW_AFTER`] after
    /// its end. Shared inputs (resolver, rules, evidence) are read once for the range.
    fn changes_in(
        &self,
        conn: &Connection,
        days: &[DayWindow],
        policy: &PrivacyPolicy,
        allocations: &[Allocation],
    ) -> Result<Changes, StoreError> {
        let mut out = Changes::default();
        let (Some(first), Some(last)) = (days.first(), days.last()) else {
            return Ok(out);
        };
        if allocations.is_empty() {
            return Ok(out);
        }
        let resolver = self.window_context_resolver()?;
        let rules = rules(conn)?;
        out.markers =
            self.evidence_or_unavailable(conn, first.start, last.end + EVIDENCE_WINDOW_AFTER);
        for day in days {
            let of_day: Vec<&Allocation> = allocations
                .iter()
                .filter(|a| a.local_date == day.date)
                .collect();
            if of_day.is_empty() {
                continue;
            }
            let records = records_in(conn, policy, day.start, day.end)?;
            let contexts = contexts_of(policy, &records.activities, &resolver);
            let until = day.end + EVIDENCE_WINDOW_AFTER;
            let evidence: Option<Vec<_>> = out.markers.as_ref().map(|markers| {
                markers
                    .iter()
                    .filter(|m| m.occurred_at >= day.start && m.occurred_at < until)
                    .cloned()
                    .collect()
            });
            let ledger = build_day_ledger(*day, &records, LEDGER_GAP, None, day.end);
            let input = ReviewInput {
                date: day.date,
                ledger: &ledger,
                activities: &records.activities,
                idle_periods: &records.idle_periods,
                contexts: &contexts,
                rules: &rules,
                evidence: evidence.as_deref(),
                allocations: &[],
            };
            let reader = SliceReader::new(&input);
            for allocation in of_day {
                out.changes
                    .insert(allocation.id, reader.changes(allocation));
            }
        }
        Ok(out)
    }
}

/// Whether a snapshot reads your development activity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Activity {
    /// Read it (schema 1.2).
    With,
    /// Leave it out (`activity: None`).
    Without,
}

#[derive(Default)]
struct Changes {
    changes: HashMap<AllocationId, Vec<AllocationChange>>,
    /// Your evidence of the whole range, `None` when it could not be read.
    markers: Option<Vec<EvidenceMarker>>,
}

/// The kind of each event the allocations link: from your evidence markers, then from
/// the stored items (which are append-only) for links outside them. A kind that cannot
/// be read is left out; the exporter counts it as `unknown`.
pub(crate) fn linked_kinds(
    conn: &Connection,
    allocations: &[Allocation],
    markers: Option<&[EvidenceMarker]>,
) -> HashMap<EvidenceUid, EvidenceKind> {
    let linked: BTreeSet<&EvidenceUid> = allocations.iter().flat_map(|a| &a.evidence).collect();
    let mut kinds: HashMap<EvidenceUid, EvidenceKind> = markers
        .unwrap_or_default()
        .iter()
        .filter(|m| linked.contains(&m.uid))
        .map(|m| (m.uid.clone(), m.kind))
        .collect();
    let rest: Vec<EvidenceUid> = linked
        .into_iter()
        .filter(|uid| !kinds.contains_key(*uid))
        .cloned()
        .collect();
    if !rest.is_empty() {
        match evidence_kinds_in(conn, &rest) {
            Ok(found) => kinds.extend(found),
            Err(err) => tracing::warn!(error = %err, "evidence kinds unavailable for the export"),
        }
    }
    kinds
}
