//! The day review (ADR-0018, Stages 9.3–9.5): suggested worklog entries for one local
//! day with their confidence and explanation, your decisions with what changed since,
//! and accepting or rejecting a suggestion.
//!
//! Accept and reject take only the suggestion's id: the backend rebuilds the review
//! from the stored rows and refuses an id that is no longer suggested. Nothing is
//! approved here; approving comes with editing (Stage 9.6).

use chrono::{Local, Offset, TimeZone, Utc};
use tauri::State;
use worklog_core::local_day_bounds;
use worklog_correlation::{AllocationId, DayReview};
use worklog_evidence::ProjectId;
use worklog_storage::{OpenMode, ReviewDay, SqliteStore, StoreOptions};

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
}
