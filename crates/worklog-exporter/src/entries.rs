//! Your approved entries in the export (schema 1.1, ADR-0019).
//!
//! [`build_export_with_entries`] builds the 1.0 document with [`build_export`] and adds
//! the entries; it never changes a 1.0 field. Entries are decisions read from the same
//! snapshot as the records. The caller computes their change codes with the Day review's
//! `SliceReader`; nothing here reads or interprets anything of its own.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use chrono::TimeZone;
use worklog_core::{DayRecords, PrivacyPolicy, SessionId};
use worklog_correlation::{
    ActivityCategory, Allocation, AllocationChange, AllocationId, AllocationOrigin,
    AllocationStatus, RowRef,
};
use worklog_evidence::{EvidenceKind, EvidenceUid, ProjectId};

use crate::build::{ExportOptions, build_export};
use crate::range::ExportDays;
use crate::v1;

/// Evidence count key for a linked event whose kind can no longer be read.
pub const UNKNOWN_EVIDENCE_KIND: &str = "unknown";

/// A project as the export needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectInfo {
    /// Project id.
    pub id: ProjectId,
    /// Name.
    pub name: String,
    /// Archived.
    pub archived: bool,
}

/// Your decisions for an export, read in the same snapshot as the records.
#[derive(Debug, Clone, Default)]
pub struct EntryInput {
    /// Allocations of the exported dates, in any status. Only approved ones are exported;
    /// drafts are counted; rejected ones are ignored.
    pub allocations: Vec<Allocation>,
    /// Changes since you decided, per allocation, as the Day review reports them now.
    pub changes: HashMap<AllocationId, Vec<AllocationChange>>,
    /// The kind of your linked events, by uid. A uid missing here counts as
    /// [`UNKNOWN_EVIDENCE_KIND`].
    pub evidence_kinds: HashMap<EvidenceUid, EvidenceKind>,
    /// Projects; only those an exported entry uses are written.
    pub projects: Vec<ProjectInfo>,
}

/// Builds the export document with your approved entries (schema 1.1).
///
/// The 1.0 fields are exactly those [`build_export`] produces for the same arguments.
/// Requirements on `records`, `policy` and `tz` are those of [`build_export`].
#[must_use]
pub fn build_export_with_entries<Tz: TimeZone>(
    days: &ExportDays,
    tz: &Tz,
    records: &DayRecords,
    policy: &PrivacyPolicy,
    options: &ExportOptions,
    input: &EntryInput,
) -> v1::ExportDocument {
    let mut document = build_export(days, tz, records, policy, options);
    document.schema_version = v1::SCHEMA_VERSION_1_1.to_owned();

    let sessions = row_sessions(records);
    let mut range_summary = v1::EntriesSummary::default();
    let mut used_projects = BTreeSet::new();
    for day in &mut document.days {
        let mut summary = v1::EntriesSummary::default();
        let mut approved = Vec::new();
        for allocation in input
            .allocations
            .iter()
            .filter(|a| a.local_date == day.date)
        {
            match allocation.status {
                AllocationStatus::Draft => summary.draft_count += 1,
                AllocationStatus::Rejected => {}
                AllocationStatus::Approved => {
                    let changes = input
                        .changes
                        .get(&allocation.id)
                        .map_or(&[][..], Vec::as_slice);
                    let entry = entry(allocation, changes, &input.evidence_kinds, &sessions);
                    summary.approved_count += 1;
                    summary.observed_active_ms += entry.observed_active_ms;
                    summary.observed_idle_ms += entry.observed_idle_ms;
                    summary.unobserved_ms += entry.unobserved_ms;
                    if !entry.changes.is_empty() {
                        summary.changed_count += 1;
                    }
                    if let Some(project) = allocation.project {
                        used_projects.insert(project);
                    }
                    approved.push(entry);
                }
            }
        }
        approved.sort_by_key(|e| (e.ranges.first().map(|r| r.start), e.id));
        range_summary.add(&summary);
        day.entries = Some(v1::DayEntries { summary, approved });
    }
    document.summary.entries = Some(range_summary);

    let mut projects: Vec<v1::Project> = input
        .projects
        .iter()
        .filter(|p| used_projects.contains(&p.id))
        .map(|p| v1::Project {
            id: p.id.0,
            name: p.name.clone(),
            archived: p.archived,
        })
        .collect();
    projects.sort_by_key(|p| p.id);
    projects.dedup_by_key(|p| p.id);
    document.projects = Some(projects);
    document
}

/// The session of every activity and idle row in the snapshot.
fn row_sessions(records: &DayRecords) -> HashMap<RowRef, SessionId> {
    let activities = records
        .activities
        .iter()
        .map(|a| (RowRef::Activity(a.id), a.session_id));
    let idle = records
        .idle_periods
        .iter()
        .map(|i| (RowRef::Idle(i.id), i.session_id));
    activities.chain(idle).collect()
}

fn entry(
    allocation: &Allocation,
    changes: &[AllocationChange],
    kinds: &HashMap<EvidenceUid, EvidenceKind>,
    sessions: &HashMap<RowRef, SessionId>,
) -> v1::Entry {
    let ranges = ranges(allocation, sessions);
    let sum = |kind: v1::RangeType| {
        ranges
            .iter()
            .filter(|r| r.range_type == kind)
            .map(|r| r.duration_ms)
            .sum()
    };
    let mut evidence: BTreeMap<String, u32> = BTreeMap::new();
    for uid in &allocation.evidence {
        let key = kinds.get(uid).map_or(UNKNOWN_EVIDENCE_KIND, |k| k.as_str());
        *evidence.entry(key.to_owned()).or_default() += 1;
    }
    let changes: BTreeSet<v1::ChangeCode> = changes.iter().map(change_code).collect();
    v1::Entry {
        id: allocation.id.0,
        kind: if allocation.unobserved.is_some() {
            v1::EntryKind::Unobserved
        } else {
            v1::EntryKind::Observed
        },
        origin: origin(allocation.origin),
        project_id: allocation.project.map(|p| p.0),
        category: allocation.category.map(category),
        note: allocation.note.clone(),
        approved_at: allocation.approved_at.unwrap_or(allocation.updated_at),
        observed_active_ms: sum(v1::RangeType::Activity),
        observed_idle_ms: sum(v1::RangeType::Idle),
        unobserved_ms: sum(v1::RangeType::Unobserved),
        ranges,
        evidence,
        activity_ids: None,
        ticket_keys: None,
        changes: changes.into_iter().collect(),
    }
}

/// The entry's time in time order, adjacent slices of one type and session joined.
fn ranges(allocation: &Allocation, sessions: &HashMap<RowRef, SessionId>) -> Vec<v1::EntryRange> {
    let mut slices = allocation.slices.clone();
    slices.sort_by_key(|s| (s.start, s.end, s.source));
    let mut out: Vec<v1::EntryRange> = Vec::with_capacity(slices.len() + 1);
    for slice in slices {
        let range_type = match slice.source {
            RowRef::Activity(_) => v1::RangeType::Activity,
            RowRef::Idle(_) => v1::RangeType::Idle,
        };
        let session_id = sessions.get(&slice.source).map(|s| s.0);
        if let Some(last) = out.last_mut()
            && last.end == slice.start
            && last.range_type == range_type
            && last.session_id == session_id
        {
            last.end = slice.end;
            last.duration_ms += slice.duration_ms();
            continue;
        }
        out.push(v1::EntryRange {
            range_type,
            session_id,
            start: slice.start,
            end: slice.end,
            duration_ms: slice.duration_ms(),
        });
    }
    if let Some(range) = allocation.unobserved {
        out.push(v1::EntryRange {
            range_type: v1::RangeType::Unobserved,
            session_id: None,
            start: range.start,
            end: range.end,
            duration_ms: (range.end - range.start).num_milliseconds(),
        });
        out.sort_by_key(|r| (r.start, r.end));
    }
    out
}

const fn change_code(change: &AllocationChange) -> v1::ChangeCode {
    match change {
        AllocationChange::SliceMissing { .. } => v1::ChangeCode::SliceMissing,
        AllocationChange::SliceOutsideRow { .. } => v1::ChangeCode::SliceOutsideRow,
        AllocationChange::ProjectChanged { .. } => v1::ChangeCode::ProjectChanged,
        AllocationChange::CategoryChanged { .. } => v1::ChangeCode::CategoryChanged,
        AllocationChange::EvidenceMissing { .. } => v1::ChangeCode::EvidenceMissing,
        AllocationChange::EvidenceNotSeenUpstream { .. } => v1::ChangeCode::EvidenceNotSeenUpstream,
        AllocationChange::EvidenceUnavailable => v1::ChangeCode::EvidenceUnavailable,
    }
}

const fn origin(origin: AllocationOrigin) -> v1::EntryOrigin {
    match origin {
        AllocationOrigin::Suggestion => v1::EntryOrigin::Suggestion,
        AllocationOrigin::SuggestionEdited => v1::EntryOrigin::SuggestionEdited,
        AllocationOrigin::Manual => v1::EntryOrigin::Manual,
        AllocationOrigin::UnobservedManual => v1::EntryOrigin::UnobservedManual,
    }
}

const fn category(category: ActivityCategory) -> v1::Category {
    match category {
        ActivityCategory::Development => v1::Category::Development,
        ActivityCategory::MeetingDiscussion => v1::Category::MeetingDiscussion,
        ActivityCategory::ResearchDocumentation => v1::Category::ResearchDocumentation,
        ActivityCategory::ReviewTesting => v1::Category::ReviewTesting,
        ActivityCategory::PlanningCoordination => v1::Category::PlanningCoordination,
        ActivityCategory::OtherWork => v1::Category::OtherWork,
        ActivityCategory::Unclassified => v1::Category::Unclassified,
    }
}
