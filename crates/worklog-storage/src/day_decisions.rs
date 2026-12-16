//! Accepting and rejecting suggestions of the day review (ADR-0018, Stage 9.5).
//!
//! The suggestion is never taken from the caller: the review is rebuilt from the stored
//! rows, the suggestion found by its id, and its members, evidence and readings stored
//! from that. A suggestion that changed meanwhile (another id) is refused, so what you
//! accept is what is suggested now. The write itself is validated again by
//! [`SqliteStore::create_allocation`].
//!
//! Entries you make yourself (Stage 9.6) follow the same pattern: the caller names the
//! time ranges, but how they read (the basis snapshot) is always computed here from the
//! stored rows, never taken from the caller.

use chrono::{DateTime, TimeDelta, Utc};
use worklog_core::{DayWindow, LiveTail, StoreError};
use worklog_correlation::{
    ActivityCategory, AllocationId, DayReview, ReviewInput, RowRef, Slice, SliceReader,
    SliceReading, SuggestedCategory, SuggestedProject, Suggestion, UnobservedRange,
    build_day_ledger, build_day_review,
};
use worklog_evidence::ProjectId;

use crate::allocations::{AllocationError, AllocationSource, NewAllocation};
use crate::day_review::DayReviewData;
use crate::store::SqliteStore;

/// The day being reviewed and how its ledger is built.
#[derive(Debug, Clone)]
pub struct ReviewDay {
    /// The local day.
    pub day: DayWindow,
    /// IANA name of the time zone the day was computed in (stored with decisions).
    pub time_zone: String,
    /// UTC offset at the start of the day, in minutes.
    pub utc_offset_minutes: i32,
    /// Gaps longer than this are unrecorded time.
    pub gap_threshold: TimeDelta,
    /// The running session, read after the rows.
    pub live: Option<LiveTail>,
    /// Now.
    pub now: DateTime<Utc>,
}

fn review_of(data: &DayReviewData, day: &ReviewDay) -> DayReview {
    with_input(data, day, build_day_review)
}

fn with_input<R>(
    data: &DayReviewData,
    day: &ReviewDay,
    then: impl FnOnce(&ReviewInput<'_>) -> R,
) -> R {
    let ledger = build_day_ledger(day.day, &data.records, day.gap_threshold, day.live, day.now);
    then(&ReviewInput {
        date: day.day.date,
        ledger: &ledger,
        activities: &data.records.activities,
        idle_periods: &data.records.idle_periods,
        contexts: &data.contexts,
        rules: &data.rules,
        evidence: data.evidence.as_deref(),
        allocations: &data.allocations,
    })
}

/// What you record on an entry you make yourself.
#[derive(Debug, Clone, Default)]
pub struct EntryFields {
    /// Project (must be active).
    pub project: Option<ProjectId>,
    /// Category.
    pub category: Option<ActivityCategory>,
    /// Note (trimmed; empty means none; at most 2000 characters).
    pub note: Option<String>,
}

impl EntryFields {
    /// The fields with the note trimmed (empty means none); refused without a project
    /// or category.
    fn checked(&self) -> Result<Self, AllocationError> {
        if self.project.is_none() && self.category.is_none() {
            return Err(AllocationError::Invalid("choose a project or a category"));
        }
        Ok(Self {
            project: self.project,
            category: self.category,
            note: self
                .note
                .as_deref()
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .map(str::to_owned),
        })
    }
}

/// The time ranges of a suggestion's members.
fn member_slices(suggestion: &Suggestion) -> Vec<Slice> {
    suggestion
        .members
        .iter()
        .map(|m| Slice {
            source: RowRef::Activity(m.activity_id),
            start: m.start,
            end: m.end,
        })
        .collect()
}

impl SqliteStore {
    /// The day review as stored now. Read only.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure.
    pub fn review_day(&self, day: &ReviewDay) -> Result<DayReview, StoreError> {
        Ok(review_of(&self.day_review_data(&day.day)?, day))
    }

    /// The day review of inputs read earlier (so the tracker status can be read after
    /// the rows).
    #[must_use]
    pub fn review_data_to_review(&self, data: &DayReviewData, day: &ReviewDay) -> DayReview {
        review_of(data, day)
    }

    /// Accepts a suggestion as a draft. When it names several candidate projects, choose
    /// one of them with `project` (the entry is then `suggestion_edited`); otherwise
    /// `project` must be `None` or the suggested project.
    ///
    /// # Errors
    /// [`AllocationError::Invalid`] when the suggestion no longer exists, was rejected,
    /// or would record neither a project nor a category; the rules of
    /// [`SqliteStore::create_allocation`]; backend failures.
    pub fn accept_suggestion(
        &mut self,
        day: &ReviewDay,
        suggestion_id: &str,
        project: Option<ProjectId>,
    ) -> Result<AllocationId, AllocationError> {
        let request = self.suggestion_request(day, suggestion_id, project)?;
        if request.project.is_none() && request.category.is_none() {
            return Err(AllocationError::Invalid(
                "nothing to accept: neither a project nor a category is suggested",
            ));
        }
        self.create_allocation(&request, day.now)
    }

    /// Rejects a suggestion: its time stays unallocated and it is shown as rejected
    /// while it is suggested with the same members. Undo by deleting the rejected entry.
    ///
    /// # Errors
    /// [`AllocationError::Invalid`] when the suggestion no longer exists or is already
    /// rejected; backend failures.
    pub fn reject_suggestion_by_id(
        &mut self,
        day: &ReviewDay,
        suggestion_id: &str,
    ) -> Result<AllocationId, AllocationError> {
        let request = self.suggestion_request(day, suggestion_id, None)?;
        self.reject_suggestion(&request, day.now)
    }

    fn suggestion_request(
        &self,
        day: &ReviewDay,
        suggestion_id: &str,
        project: Option<ProjectId>,
    ) -> Result<NewAllocation, AllocationError> {
        let data = self.day_review_data(&day.day)?;
        let review = review_of(&data, day);
        let suggestion = review
            .suggestions
            .into_iter()
            .find(|s| s.suggestion_id == suggestion_id)
            .ok_or(AllocationError::Invalid(
                "this suggestion changed; reload the day and try again",
            ))?;
        if suggestion.rejected {
            return Err(AllocationError::Invalid(
                "this suggestion was rejected; undo the rejection first",
            ));
        }
        if suggestion.open_session {
            return Err(AllocationError::SessionActive);
        }
        let (project, edited) = match (&suggestion.project, project) {
            (SuggestedProject::Resolved { project: p }, None) => (Some(*p), false),
            (SuggestedProject::Resolved { project: p }, Some(chosen)) if *p == chosen => {
                (Some(chosen), false)
            }
            (SuggestedProject::Ambiguous { projects }, Some(chosen)) => {
                if !projects.contains(&chosen) {
                    return Err(AllocationError::Invalid(
                        "choose one of the projects this time points at",
                    ));
                }
                (Some(chosen), true)
            }
            (SuggestedProject::Ambiguous { .. } | SuggestedProject::Unresolved, None) => {
                (None, false)
            }
            _ => {
                return Err(AllocationError::Invalid(
                    "other projects are set when editing an entry",
                ));
            }
        };
        let category = match &suggestion.category {
            SuggestedCategory::Suggested { category } => Some(*category),
            _ => None,
        };
        let slices = member_slices(&suggestion);
        let basis = with_input(&data, day, |input| SliceReader::new(input).basis(&slices));
        Ok(NewAllocation {
            day: day.day,
            time_zone: day.time_zone.clone(),
            utc_offset_minutes: day.utc_offset_minutes,
            project,
            category,
            note: None,
            source: AllocationSource::Suggestion {
                suggestion_id: suggestion.suggestion_id.clone(),
                slices,
                evidence: suggestion.evidence.clone(),
                edited,
            },
            basis,
        })
    }
    /// Creates a draft from time ranges of activity or idle rows you chose (Stage 9.6).
    /// The ranges are read against the stored rows of `day` here; a range whose row is
    /// not among them, or that is outside its row, is refused. The write is validated
    /// again by [`SqliteStore::create_allocation`] (inside the day, finished session, not
    /// in another entry).
    ///
    /// # Errors
    /// [`AllocationError::Invalid`] without a project or category or without time;
    /// [`AllocationError::SourceMissing`], [`AllocationError::OutsideSource`]; the rules
    /// of [`SqliteStore::create_allocation`]; backend failures.
    pub fn allocate_ranges(
        &mut self,
        day: &ReviewDay,
        slices: &[Slice],
        fields: &EntryFields,
    ) -> Result<AllocationId, AllocationError> {
        let EntryFields {
            project,
            category,
            note,
        } = fields.checked()?;
        if slices.is_empty() {
            return Err(AllocationError::Invalid("choose the time to allocate"));
        }
        let data = self.day_review_data(&day.day)?;
        let basis = with_input(&data, day, |input| SliceReader::new(input).basis(slices));
        for reading in &basis.slices {
            match reading.reading {
                SliceReading::Missing => return Err(AllocationError::SourceMissing),
                SliceReading::OutsideRow => return Err(AllocationError::OutsideSource),
                _ => {}
            }
        }
        let request = NewAllocation {
            day: day.day,
            time_zone: day.time_zone.clone(),
            utc_offset_minutes: day.utc_offset_minutes,
            project,
            category,
            note,
            source: AllocationSource::Manual {
                slices: slices.to_vec(),
            },
            basis,
        };
        self.create_allocation(&request, day.now)
    }

    /// Adds time that was not observed (a meeting away from the computer) as a draft
    /// (Stage 9.6). It is always reported apart from observed time, and refused where
    /// anything was recorded.
    ///
    /// # Errors
    /// [`AllocationError::Invalid`] without a project or category or with an empty
    /// range; [`AllocationError::ObservedTime`], [`AllocationError::Overlap`],
    /// [`AllocationError::OutsideDay`], [`AllocationError::SessionActive`]; backend
    /// failures.
    pub fn add_unobserved_time(
        &mut self,
        day: &ReviewDay,
        range: UnobservedRange,
        fields: &EntryFields,
    ) -> Result<AllocationId, AllocationError> {
        let EntryFields {
            project,
            category,
            note,
        } = fields.checked()?;
        let data = self.day_review_data(&day.day)?;
        let basis = with_input(&data, day, |input| SliceReader::new(input).basis(&[]));
        let request = NewAllocation {
            day: day.day,
            time_zone: day.time_zone.clone(),
            utc_offset_minutes: day.utc_offset_minutes,
            project,
            category,
            note,
            source: AllocationSource::Unobserved(range),
            basis,
        };
        self.create_allocation(&request, day.now)
    }
}
