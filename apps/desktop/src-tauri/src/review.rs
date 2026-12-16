//! The day review (ADR-0018, Stages 9.3–9.6): suggested worklog entries for one local
//! day with their confidence and explanation, your decisions with what changed since,
//! accepting or rejecting a suggestion, and editing your entries.
//!
//! Accept and reject take only the suggestion's id: the backend rebuilds the review
//! from the stored rows and refuses an id that is no longer suggested. Entries you make
//! from chosen time ranges are read against the stored rows here too: their basis
//! snapshot is never taken from the caller. Every write goes through the storage
//! layer's transactional validation and writes one audit event per entry it changes.

use chrono::{DateTime, Local, Offset, TimeZone, Utc};
use serde::Deserialize;
use tauri::State;
use worklog_core::local_day_bounds;
use worklog_correlation::{ActivityCategory, AllocationId, DayReview, Slice, UnobservedRange};
use worklog_evidence::ProjectId;
use worklog_storage::{
    AllocationEdit, AllocationEvent, EntryFields, OpenMode, ReviewDay, Split, SqliteStore,
    StoreOptions,
};

use crate::commands::{blocking, gap_threshold, live_tail, open, parse_date};
use crate::error::CommandError;
use crate::state::AppState;

/// The local day `date` as the review builds it. The tracker status is read when this
/// is called: for the read command after the rows (as for the dashboard).
fn review_day(
    date: chrono::NaiveDate,
    gap: chrono::TimeDelta,
    live: Option<worklog_core::LiveTail>,
) -> Result<ReviewDay, CommandError> {
    let day = local_day_bounds(date, &Local)
        .map_err(|err| CommandError::InvalidInput(err.to_string()))?;
    let offset = Local
        .offset_from_utc_datetime(&day.start.naive_utc())
        .fix()
        .local_minus_utc()
        / 60;
    Ok(ReviewDay {
        day,
        time_zone: iana_time_zone::get_timezone().unwrap_or_else(|_| "Local".to_owned()),
        utc_offset_minutes: offset,
        gap_threshold: gap,
        live,
        now: Utc::now(),
    })
}

/// Suggestions, idle and excluded time, your decisions and your development events for
/// `date` (YYYY-MM-DD, local). Read only.
#[tauri::command]
pub async fn get_day_review(
    state: State<'_, AppState>,
    date: String,
) -> Result<DayReview, CommandError> {
    let date = parse_date(&date)?;
    let db = state.db_path.clone();
    let tracker = state.tracker.clone();
    let gap = gap_threshold(&state)?;
    blocking(move || {
        let store = SqliteStore::open(&db, OpenMode::ReadOnly, StoreOptions::default())?;
        let mut day = review_day(date, gap, None)?;
        let data = store.day_review_data(&day.day)?;
        // As for the dashboard: the tracker status is read after the rows.
        day.live = live_tail(tracker.status());
        Ok(store.review_data_to_review(&data, &day))
    })
    .await
}

/// Accepts the suggestion `suggestionId` of `date` as a draft entry. `projectId` picks
/// one of several candidate projects; leave it out otherwise.
#[tauri::command]
pub async fn accept_suggestion(
    state: State<'_, AppState>,
    date: String,
    suggestion_id: String,
    project_id: Option<i64>,
) -> Result<AllocationId, CommandError> {
    let date = parse_date(&date)?;
    let db = state.db_path.clone();
    let live = live_tail(state.tracker.status());
    let gap = gap_threshold(&state)?;
    blocking(move || {
        let day = review_day(date, gap, live)?;
        let mut store = open(&db)?;
        Ok(store.accept_suggestion(&day, &suggestion_id, project_id.map(ProjectId))?)
    })
    .await
}

/// Rejects the suggestion `suggestionId` of `date`; its time stays unallocated.
#[tauri::command]
pub async fn reject_suggestion(
    state: State<'_, AppState>,
    date: String,
    suggestion_id: String,
) -> Result<AllocationId, CommandError> {
    let date = parse_date(&date)?;
    let db = state.db_path.clone();
    let live = live_tail(state.tracker.status());
    let gap = gap_threshold(&state)?;
    blocking(move || {
        let day = review_day(date, gap, live)?;
        let mut store = open(&db)?;
        Ok(store.reject_suggestion_by_id(&day, &suggestion_id)?)
    })
    .await
}

/// Deletes a draft or rejected entry (undoing an accept or a reject). Approved entries
/// are refused.
#[tauri::command]
pub async fn delete_allocation(
    state: State<'_, AppState>,
    allocation_id: i64,
) -> Result<(), CommandError> {
    let db = state.db_path.clone();
    blocking(move || {
        let mut store = open(&db)?;
        Ok(store.delete_allocation(AllocationId(allocation_id), Utc::now())?)
    })
    .await
}

// ----- Stage 9.6: editing ---------------------------------------------------------------

/// An instant in RFC 3339 (as the frontend's `Date.toISOString()` writes it).
fn parse_instant(text: &str) -> Result<DateTime<Utc>, CommandError> {
    DateTime::parse_from_rfc3339(text)
        .map(|t| t.with_timezone(&Utc))
        .map_err(|_| CommandError::InvalidInput(format!("not a valid time: {text}")))
}

/// How to split a draft, as the frontend sends it.
#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum SplitRequest {
    /// At a time: what comes after it moves to the new entry.
    At {
        /// RFC 3339.
        at: String,
    },
    /// These time ranges (as stored on the entry) move to the new entry.
    Slices {
        /// The ranges.
        slices: Vec<Slice>,
    },
}

impl SplitRequest {
    fn into_split(self) -> Result<Split, CommandError> {
        Ok(match self {
            Self::At { at } => Split::At(parse_instant(&at)?),
            Self::Slices { slices } => Split::Slices(slices),
        })
    }
}

fn fields(
    project_id: Option<i64>,
    category: Option<ActivityCategory>,
    note: Option<String>,
) -> EntryFields {
    EntryFields {
        project: project_id.map(ProjectId),
        category,
        note,
    }
}

/// Sets a draft's project, category and note, all three as given (`null` clears one).
#[tauri::command]
pub async fn edit_allocation(
    state: State<'_, AppState>,
    allocation_id: i64,
    project_id: Option<i64>,
    category: Option<ActivityCategory>,
    note: Option<String>,
) -> Result<(), CommandError> {
    let db = state.db_path.clone();
    let edit = AllocationEdit {
        project: Some(project_id.map(ProjectId)),
        category: Some(category),
        note: Some(note),
    };
    blocking(move || {
        let mut store = open(&db)?;
        Ok(store.edit_allocation(AllocationId(allocation_id), &edit, Utc::now())?)
    })
    .await
}

/// Splits a draft in two; returns the new entry's id.
#[tauri::command]
pub async fn split_allocation(
    state: State<'_, AppState>,
    allocation_id: i64,
    split: SplitRequest,
) -> Result<AllocationId, CommandError> {
    let db = state.db_path.clone();
    let split = split.into_split()?;
    blocking(move || {
        let mut store = open(&db)?;
        Ok(store.split_allocation(AllocationId(allocation_id), &split, Utc::now())?)
    })
    .await
}

/// Merges drafts of the same day into `targetId`; the others are removed.
#[tauri::command]
pub async fn merge_allocations(
    state: State<'_, AppState>,
    target_id: i64,
    other_ids: Vec<i64>,
) -> Result<(), CommandError> {
    let db = state.db_path.clone();
    let others: Vec<AllocationId> = other_ids.into_iter().map(AllocationId).collect();
    blocking(move || {
        let mut store = open(&db)?;
        Ok(store.merge_allocations(AllocationId(target_id), &others, Utc::now())?)
    })
    .await
}

/// Approves drafts: all of them or none.
#[tauri::command]
pub async fn approve_allocations(
    state: State<'_, AppState>,
    allocation_ids: Vec<i64>,
) -> Result<(), CommandError> {
    if allocation_ids.is_empty() {
        return Err(CommandError::InvalidInput(
            "choose entries to approve".into(),
        ));
    }
    let db = state.db_path.clone();
    let ids: Vec<AllocationId> = allocation_ids.into_iter().map(AllocationId).collect();
    blocking(move || {
        let mut store = open(&db)?;
        Ok(store.approve_allocations(&ids, Utc::now())?)
    })
    .await
}

/// Reopens an approved or rejected entry as a draft.
#[tauri::command]
pub async fn reopen_allocation(
    state: State<'_, AppState>,
    allocation_id: i64,
) -> Result<(), CommandError> {
    let db = state.db_path.clone();
    blocking(move || {
        let mut store = open(&db)?;
        Ok(store.reopen_allocation(AllocationId(allocation_id), Utc::now())?)
    })
    .await
}

/// Rejects a draft: its time returns to the suggestions.
#[tauri::command]
pub async fn reject_allocation(
    state: State<'_, AppState>,
    allocation_id: i64,
) -> Result<(), CommandError> {
    let db = state.db_path.clone();
    blocking(move || {
        let mut store = open(&db)?;
        Ok(store.reject_allocation(AllocationId(allocation_id), Utc::now())?)
    })
    .await
}

/// The audit history of an entry, oldest first. Read only.
#[tauri::command]
pub async fn allocation_history(
    state: State<'_, AppState>,
    allocation_id: i64,
) -> Result<Vec<AllocationEvent>, CommandError> {
    let db = state.db_path.clone();
    blocking(move || {
        let store = SqliteStore::open(&db, OpenMode::ReadOnly, StoreOptions::default())?;
        Ok(store.allocation_history(AllocationId(allocation_id))?)
    })
    .await
}

/// Creates a draft entry from activity or idle time ranges of `date` you chose. How
/// the ranges read is computed from the stored rows, never taken from the request.
#[tauri::command]
pub async fn allocate_time(
    state: State<'_, AppState>,
    date: String,
    slices: Vec<Slice>,
    project_id: Option<i64>,
    category: Option<ActivityCategory>,
    note: Option<String>,
) -> Result<AllocationId, CommandError> {
    let date = parse_date(&date)?;
    let db = state.db_path.clone();
    let live = live_tail(state.tracker.status());
    let gap = gap_threshold(&state)?;
    let fields = fields(project_id, category, note);
    blocking(move || {
        let day = review_day(date, gap, live)?;
        let mut store = open(&db)?;
        Ok(store.allocate_ranges(&day, &slices, &fields)?)
    })
    .await
}

/// Adds time of `date` that was not observed (`start`/`end` in RFC 3339) as a draft. It
/// is always reported apart from observed time.
#[tauri::command]
pub async fn add_unobserved_time(
    state: State<'_, AppState>,
    date: String,
    start: String,
    end: String,
    project_id: Option<i64>,
    category: Option<ActivityCategory>,
    note: Option<String>,
) -> Result<AllocationId, CommandError> {
    let date = parse_date(&date)?;
    let range = UnobservedRange {
        start: parse_instant(&start)?,
        end: parse_instant(&end)?,
    };
    let db = state.db_path.clone();
    let live = live_tail(state.tracker.status());
    let gap = gap_threshold(&state)?;
    let fields = fields(project_id, category, note);
    blocking(move || {
        let day = review_day(date, gap, live)?;
        let mut store = open(&db)?;
        Ok(store.add_unobserved_time(&day, range, &fields)?)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_review_day_records_the_zone_and_offset() {
        let date = parse_date("2026-12-08").unwrap();
        let day = review_day(date, chrono::TimeDelta::seconds(10), None).unwrap();
        assert_eq!(day.day.date, date);
        assert!(!day.time_zone.is_empty());
        assert!((-1440..=1440).contains(&day.utc_offset_minutes));
    }

    #[test]
    fn an_unknown_suggestion_is_refused_without_writing() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let day = review_day(
            parse_date("2026-12-08").unwrap(),
            chrono::TimeDelta::seconds(10),
            None,
        )
        .unwrap();
        let err: CommandError = store
            .accept_suggestion(&day, &"a".repeat(64), None)
            .unwrap_err()
            .into();
        assert!(matches!(err, CommandError::InvalidInput(_)));
    }

    #[test]
    fn a_split_request_is_read_from_the_frontend_shape() {
        let at: SplitRequest =
            serde_json::from_str(r#"{"kind":"at","at":"2026-12-08T10:15:00.000Z"}"#).unwrap();
        assert!(
            matches!(at.into_split().unwrap(), Split::At(t) if t.to_rfc3339() == "2026-12-08T10:15:00+00:00")
        );
        let slices: SplitRequest = serde_json::from_str(
            r#"{"kind":"slices","slices":[{"source":{"kind":"idle","id":3},
                "start":"2026-12-08T10:00:00Z","end":"2026-12-08T10:05:00Z"}]}"#,
        )
        .unwrap();
        assert!(matches!(slices.into_split().unwrap(), Split::Slices(s) if s.len() == 1));
        let bad: SplitRequest = serde_json::from_str(r#"{"kind":"at","at":"10:15"}"#).unwrap();
        assert!(matches!(
            bad.into_split(),
            Err(CommandError::InvalidInput(_))
        ));
    }

    #[test]
    fn a_category_is_read_in_its_stored_form() {
        let c: ActivityCategory = serde_json::from_str(r#""unclassified""#).unwrap();
        assert_eq!(c, ActivityCategory::Unclassified);
        assert!(serde_json::from_str::<ActivityCategory>(r#""fun""#).is_err());
    }

    #[test]
    fn refused_edits_are_invalid_input_and_write_nothing() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let day = review_day(
            parse_date("2026-12-08").unwrap(),
            chrono::TimeDelta::seconds(10),
            None,
        )
        .unwrap();
        let err: CommandError = store
            .allocate_ranges(&day, &[], &fields(None, None, Some("note".into())))
            .unwrap_err()
            .into();
        assert!(matches!(err, CommandError::InvalidInput(_)));
        let err: CommandError = store
            .edit_allocation(AllocationId(1), &AllocationEdit::default(), Utc::now())
            .unwrap_err()
            .into();
        assert!(matches!(err, CommandError::InvalidInput(_)));
        let err: CommandError = store
            .approve_allocations(&[AllocationId(1)], Utc::now())
            .unwrap_err()
            .into();
        assert!(matches!(err, CommandError::InvalidInput(_)));
        let start = day.day.start + chrono::TimeDelta::hours(9);
        let err: CommandError = store
            .add_unobserved_time(
                &day,
                UnobservedRange { start, end: start },
                &fields(None, Some(ActivityCategory::OtherWork), None),
            )
            .unwrap_err()
            .into();
        assert!(matches!(err, CommandError::InvalidInput(_)));
        assert!(
            store
                .allocation_history(AllocationId(1))
                .unwrap()
                .is_empty()
        );
    }
}
