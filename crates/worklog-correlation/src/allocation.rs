//! Your worklog decisions (ADR-0018, Stage 9.4): allocations of time ranges of activity
//! and idle rows, or of time that was not observed, to a project and/or category.
//!
//! These are the only Stage 9 records that are stored. This module holds their pure
//! model: the basis snapshot taken when you decide, and change detection when read. A
//! decision never changes by itself; when the current interpretation of its slices
//! differs from the snapshot, it is flagged as changed since you decided.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use worklog_core::{ActivityId, IdlePeriodId, IdleReason, SessionId};
use worklog_evidence::{EvidenceUid, ProjectId};

use crate::category::{ActivityCategory, CategoryClassifier};
use crate::ledger::RowRef;
use crate::review::{
    ENGINE_VERSION, EVIDENCE_WINDOW_AFTER, ReviewInput, SuggestedCategory, SuggestedProject,
    project_suggestion, rule_category,
};

/// Longest note, in characters.
pub const MAX_NOTE_CHARS: usize = 2000;

/// Row id of an `allocations` row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AllocationId(pub i64);

/// Where a decision stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AllocationStatus {
    /// Editable; not yet approved.
    Draft,
    /// Approved by you. Read-only until reopened.
    Approved,
    /// Rejected: its time is not allocated, and the suggestion it came from is marked.
    Rejected,
}

impl AllocationStatus {
    /// The stored text form.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Approved => "approved",
            Self::Rejected => "rejected",
        }
    }

    /// Parses the stored text form.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        [Self::Draft, Self::Approved, Self::Rejected]
            .into_iter()
            .find(|s| s.as_str() == text)
    }
}

/// How a decision was made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AllocationOrigin {
    /// Accepted from a suggestion as it was.
    Suggestion,
    /// From a suggestion, then edited.
    SuggestionEdited,
    /// Made by you from chosen time ranges.
    Manual,
    /// Time you add that was not observed. Always reported apart from observed time.
    UnobservedManual,
}

impl AllocationOrigin {
    /// The stored text form.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Suggestion => "suggestion",
            Self::SuggestionEdited => "suggestion_edited",
            Self::Manual => "manual",
            Self::UnobservedManual => "unobserved_manual",
        }
    }

    /// Parses the stored text form.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        [
            Self::Suggestion,
            Self::SuggestionEdited,
            Self::Manual,
            Self::UnobservedManual,
        ]
        .into_iter()
        .find(|o| o.as_str() == text)
    }
}

/// A time range of one activity or idle row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Slice {
    /// The row.
    pub source: RowRef,
    /// Start (inclusive).
    pub start: DateTime<Utc>,
    /// End (exclusive), after `start`.
    pub end: DateTime<Utc>,
}

impl Slice {
    /// Milliseconds.
    #[must_use]
    pub fn duration_ms(&self) -> i64 {
        (self.end - self.start).num_milliseconds()
    }

    /// Overlaps `other` (same row, shared time).
    #[must_use]
    pub fn overlaps(&self, other: &Self) -> bool {
        self.source == other.source && self.start < other.end && other.start < self.end
    }
}

/// A time range that was not observed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnobservedRange {
    /// Start.
    pub start: DateTime<Utc>,
    /// End, after `start`.
    pub end: DateTime<Utc>,
}

/// How the engine read one slice when you decided (or reads it now).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum SliceReading {
    /// Part of an activity.
    #[serde(rename_all = "camelCase")]
    Activity {
        /// The project its window points at.
        project: SuggestedProject,
        /// The category your rules give it.
        category: SuggestedCategory,
        /// Your events linked to it.
        evidence: Vec<EvidenceUid>,
    },
    /// Part of an idle period.
    #[serde(rename_all = "camelCase")]
    Idle {
        /// Inactivity or lock.
        reason: IdleReason,
    },
    /// The row no longer exists (an orphaned slice).
    Missing,
    /// The row exists but no longer contains the slice.
    OutsideRow,
}

/// One slice and its reading.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SliceBasis {
    /// The slice.
    pub slice: Slice,
    /// How it was read.
    pub reading: SliceReading,
}

/// The snapshot stored with a decision: how each slice was read when you decided.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AllocationBasis {
    /// The engine version that read it.
    pub engine_version: u32,
    /// Evidence could be read.
    pub evidence_available: bool,
    /// One reading per slice, in slice order.
    pub slices: Vec<SliceBasis>,
}

impl AllocationBasis {
    /// The readings of `slices`, each taken from the stored slice of the same row that
    /// contains it (after a split or merge). A slice no stored slice contains reads as
    /// [`SliceReading::Missing`].
    #[must_use]
    pub fn restricted_to(&self, slices: &[Slice]) -> Self {
        Self {
            engine_version: self.engine_version,
            evidence_available: self.evidence_available,
            slices: slices
                .iter()
                .map(|slice| SliceBasis {
                    slice: *slice,
                    reading: self
                        .slices
                        .iter()
                        .find(|b| {
                            b.slice.source == slice.source
                                && b.slice.start <= slice.start
                                && slice.end <= b.slice.end
                        })
                        .map_or(SliceReading::Missing, |b| b.reading.clone()),
                })
                .collect(),
        }
    }

    /// Joins two snapshots (a merge).
    #[must_use]
    pub fn joined(&self, other: &Self) -> Self {
        let mut slices = self.slices.clone();
        slices.extend(other.slices.iter().cloned());
        slices.sort_by_key(|a| a.slice);
        Self {
            engine_version: self.engine_version.max(other.engine_version),
            evidence_available: self.evidence_available && other.evidence_available,
            slices,
        }
    }
}

/// A stored decision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Allocation {
    /// Row id.
    pub id: AllocationId,
    /// The local date it belongs to.
    pub local_date: NaiveDate,
    /// The time zone when you decided (IANA name), for display of its history.
    pub time_zone: String,
    /// The UTC offset at the start of that day, in minutes.
    pub utc_offset_minutes: i32,
    /// Project, if any.
    pub project: Option<ProjectId>,
    /// Category, if any. `unclassified` means "reviewed, purpose not recorded".
    pub category: Option<ActivityCategory>,
    /// Your note.
    pub note: Option<String>,
    /// Status.
    pub status: AllocationStatus,
    /// How it was made.
    pub origin: AllocationOrigin,
    /// The suggestion it came from.
    pub suggestion_id: Option<String>,
    /// Time ranges of activity and idle rows, in time order (empty for unobserved time).
    pub slices: Vec<Slice>,
    /// Unobserved time you added (only for `unobserved_manual`).
    pub unobserved: Option<UnobservedRange>,
    /// Your events it refers to, by uid (survives re-sync).
    pub evidence: Vec<EvidenceUid>,
    /// How its slices were read when you decided.
    pub basis: AllocationBasis,
    /// Engine version when decided.
    pub engine_version: u32,
    /// Created.
    pub created_at: DateTime<Utc>,
    /// Last changed.
    pub updated_at: DateTime<Utc>,
    /// Approved, when approved.
    pub approved_at: Option<DateTime<Utc>>,
}

impl Allocation {
    /// Observed milliseconds (its slices).
    #[must_use]
    pub fn observed_ms(&self) -> i64 {
        self.slices.iter().map(Slice::duration_ms).sum()
    }

    /// Unobserved milliseconds you added.
    #[must_use]
    pub fn unobserved_ms(&self) -> i64 {
        self.unobserved
            .map_or(0, |r| (r.end - r.start).num_milliseconds())
    }

    /// Covers time: draft or approved.
    #[must_use]
    pub fn covers_time(&self) -> bool {
        self.status != AllocationStatus::Rejected
    }
}

/// How the current reading differs from the snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "code", rename_all = "camelCase")]
pub enum AllocationChange {
    /// The row no longer exists: an orphaned slice.
    #[serde(rename_all = "camelCase")]
    SliceMissing {
        /// The slice.
        slice: Slice,
    },
    /// The row no longer contains the slice.
    #[serde(rename_all = "camelCase")]
    SliceOutsideRow {
        /// The slice.
        slice: Slice,
    },
    /// The window now points at another project (or none).
    #[serde(rename_all = "camelCase")]
    ProjectChanged {
        /// The slice.
        slice: Slice,
        /// When you decided.
        before: SuggestedProject,
        /// Now.
        after: SuggestedProject,
    },
    /// Your rules now give another category.
    #[serde(rename_all = "camelCase")]
    CategoryChanged {
        /// The slice.
        slice: Slice,
        /// When you decided.
        before: SuggestedCategory,
        /// Now.
        after: SuggestedCategory,
    },
    /// An event it refers to is no longer among your events of the day.
    #[serde(rename_all = "camelCase")]
    EvidenceMissing {
        /// The event.
        uid: EvidenceUid,
    },
    /// An event it refers to is no longer returned upstream (kept locally).
    #[serde(rename_all = "camelCase")]
    EvidenceNotSeenUpstream {
        /// The event.
        uid: EvidenceUid,
    },
    /// Evidence could not be read now.
    EvidenceUnavailable,
}

/// Reads slices against the day's inputs: the same project, rule and evidence logic as
/// the suggestions.
#[derive(Debug)]
pub struct SliceReader<'a> {
    input: &'a ReviewInput<'a>,
    classifier: CategoryClassifier,
    activities: HashMap<ActivityId, usize>,
    idle: HashMap<IdlePeriodId, usize>,
    contexts: HashMap<ActivityId, usize>,
}

impl<'a> SliceReader<'a> {
    /// A reader of the inputs of one day.
    #[must_use]
    pub fn new(input: &'a ReviewInput<'a>) -> Self {
        Self {
            input,
            classifier: CategoryClassifier::new(input.rules),
            activities: input
                .activities
                .iter()
                .enumerate()
                .map(|(i, a)| (a.id, i))
                .collect(),
            idle: input
                .idle_periods
                .iter()
                .enumerate()
                .map(|(i, p)| (p.id, i))
                .collect(),
            contexts: input
                .contexts
                .iter()
                .enumerate()
                .map(|(i, c)| (c.activity, i))
                .collect(),
        }
    }

    /// The session of a row, when the row is among the inputs.
    #[must_use]
    pub fn session_of(&self, source: RowRef) -> Option<SessionId> {
        match source {
            RowRef::Activity(id) => self
                .activities
                .get(&id)
                .map(|&i| self.input.activities[i].session_id),
            RowRef::Idle(id) => self
                .idle
                .get(&id)
                .map(|&i| self.input.idle_periods[i].session_id),
        }
    }

    /// How one slice reads now.
    #[must_use]
    pub fn read(&self, slice: &Slice) -> SliceReading {
        match slice.source {
            RowRef::Activity(id) => {
                let Some(&i) = self.activities.get(&id) else {
                    return SliceReading::Missing;
                };
                let activity = &self.input.activities[i];
                if slice.start < activity.started_at || slice.end > activity.ended_at {
                    return SliceReading::OutsideRow;
                }
                let context = self.contexts.get(&id).map(|&c| &self.input.contexts[c]);
                let project = project_suggestion(context);
                let category = rule_category(&self.classifier.classify(&activity.details));
                let evidence = match &project {
                    SuggestedProject::Resolved { project } => self.evidence(slice, *project),
                    _ => Vec::new(),
                };
                SliceReading::Activity {
                    project,
                    category,
                    evidence,
                }
            }
            RowRef::Idle(id) => {
                let Some(&i) = self.idle.get(&id) else {
                    return SliceReading::Missing;
                };
                let period = &self.input.idle_periods[i];
                if slice.start < period.started_at || slice.end > period.ended_at {
                    return SliceReading::OutsideRow;
                }
                SliceReading::Idle {
                    reason: period.reason,
                }
            }
        }
    }

    fn evidence(&self, slice: &Slice, project: ProjectId) -> Vec<EvidenceUid> {
        let until = slice.end + EVIDENCE_WINDOW_AFTER;
        let set: BTreeSet<EvidenceUid> = self
            .input
            .evidence
            .unwrap_or_default()
            .iter()
            .filter(|m| {
                m.mine
                    && m.project == Some(project)
                    && m.occurred_at >= slice.start
                    && m.occurred_at <= until
            })
            .map(|m| m.uid.clone())
            .collect();
        set.into_iter().collect()
    }

    /// The snapshot of `slices` now.
    #[must_use]
    pub fn basis(&self, slices: &[Slice]) -> AllocationBasis {
        AllocationBasis {
            engine_version: ENGINE_VERSION,
            evidence_available: self.input.evidence.is_some(),
            slices: slices
                .iter()
                .map(|slice| SliceBasis {
                    slice: *slice,
                    reading: self.read(slice),
                })
                .collect(),
        }
    }

    /// Your events linked to any of `slices` now.
    #[must_use]
    pub fn evidence_of(&self, slices: &[Slice]) -> Vec<EvidenceUid> {
        let set: BTreeSet<EvidenceUid> = self
            .basis(slices)
            .slices
            .into_iter()
            .flat_map(|b| match b.reading {
                SliceReading::Activity { evidence, .. } => evidence,
                _ => Vec::new(),
            })
            .collect();
        set.into_iter().collect()
    }

    /// What changed since `allocation` was decided. Empty when nothing did.
    #[must_use]
    pub fn changes(&self, allocation: &Allocation) -> Vec<AllocationChange> {
        let stored: BTreeMap<Slice, &SliceReading> = allocation
            .basis
            .slices
            .iter()
            .map(|b| (b.slice, &b.reading))
            .collect();
        let mut changes = Vec::new();
        for slice in &allocation.slices {
            let now = self.read(slice);
            let before = stored.get(slice).copied();
            match (&now, before) {
                (SliceReading::Missing, _) => {
                    changes.push(AllocationChange::SliceMissing { slice: *slice });
                }
                (SliceReading::OutsideRow, _) => {
                    changes.push(AllocationChange::SliceOutsideRow { slice: *slice });
                }
                (
                    SliceReading::Activity {
                        project, category, ..
                    },
                    Some(SliceReading::Activity {
                        project: p0,
                        category: c0,
                        ..
                    }),
                ) => {
                    if project != p0 {
                        changes.push(AllocationChange::ProjectChanged {
                            slice: *slice,
                            before: p0.clone(),
                            after: project.clone(),
                        });
                    }
                    if category != c0 {
                        changes.push(AllocationChange::CategoryChanged {
                            slice: *slice,
                            before: c0.clone(),
                            after: category.clone(),
                        });
                    }
                }
                _ => {}
            }
        }
        match self.input.evidence {
            None if !allocation.evidence.is_empty() => {
                changes.push(AllocationChange::EvidenceUnavailable);
            }
            None => {}
            Some(markers) => {
                let mine: HashMap<&EvidenceUid, bool> = markers
                    .iter()
                    .filter(|m| m.mine)
                    .map(|m| (&m.uid, m.upstream_present))
                    .collect();
                for uid in &allocation.evidence {
                    match mine.get(uid) {
                        None => {
                            changes.push(AllocationChange::EvidenceMissing { uid: uid.clone() })
                        }
                        Some(false) => changes
                            .push(AllocationChange::EvidenceNotSeenUpstream { uid: uid.clone() }),
                        Some(true) => {}
                    }
                }
            }
        }
        changes
    }
}

/// Validates the parts of a decision that need no database: at least one slice or an
/// unobserved range (not both), positive and non-overlapping slices, a note of at most
/// [`MAX_NOTE_CHARS`].
///
/// # Errors
/// The reason, as text for the user.
pub fn validate_shape(
    slices: &[Slice],
    unobserved: Option<UnobservedRange>,
    note: Option<&str>,
) -> Result<(), &'static str> {
    if note.is_some_and(|n| n.chars().count() > MAX_NOTE_CHARS) {
        return Err("a note can be at most 2000 characters");
    }
    match (slices.is_empty(), unobserved) {
        (true, None) => return Err("choose the time to allocate"),
        (false, Some(_)) => return Err("unobserved time is added on its own"),
        (true, Some(range)) if range.end <= range.start => {
            return Err("the end must be after the start");
        }
        _ => {}
    }
    let mut sorted = slices.to_vec();
    sorted.sort();
    for slice in &sorted {
        if slice.end <= slice.start {
            return Err("every time range must have a positive length");
        }
    }
    for pair in sorted.windows(2) {
        if pair[0].overlaps(&pair[1]) {
            return Err("the chosen time ranges overlap");
        }
    }
    Ok(())
}

/// Cuts slices at `at`: those containing it become two. Returns `(before, after)`.
#[must_use]
pub fn split_slices_at(slices: &[Slice], at: DateTime<Utc>) -> (Vec<Slice>, Vec<Slice>) {
    let (mut before, mut after) = (Vec::new(), Vec::new());
    for slice in slices {
        if slice.end <= at {
            before.push(*slice);
        } else if slice.start >= at {
            after.push(*slice);
        } else {
            before.push(Slice { end: at, ..*slice });
            after.push(Slice {
                start: at,
                ..*slice
            });
        }
    }
    (before, after)
}
