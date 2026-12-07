//! Tauri commands. The UI never touches SQL: every command goes through the
//! `worklog-storage` repositories or the tracker handle.
//!
//! Blocking work (database, tracker round-trips) runs on a blocking worker thread so
//! the async runtime and the window stay responsive.

use std::path::{Path, PathBuf};

use chrono::{Local, NaiveDate, TimeDelta, Utc};
use serde::Serialize;
use tauri::State;
use worklog_core::{
    Activity, DailyDashboard, IdlePeriod, LiveSegmentKind, LiveTail, MatchKind, PrivacyAction,
    PrivacyPolicy, PrivacyRule, PrivacyRuleId, SessionId, TitleCaptureMode, TrackingSession,
    build_daily_dashboard, local_day_bounds,
};
use worklog_storage::{OpenMode, SqliteStore, StoreOptions};
use worklog_tracker::{CurrentSegment, TrackerStatus};

use crate::error::CommandError;
use crate::state::AppState;

/// Default and maximum number of sessions returned by [`list_sessions`].
const DEFAULT_SESSION_LIMIT: u32 = 20;
const MAX_SESSION_LIMIT: u32 = 200;

async fn blocking<T, F>(work: F) -> Result<T, CommandError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, CommandError> + Send + 'static,
{
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|err| CommandError::Internal(format!("worker failed: {err}")))?
}

fn open(db_path: &Path) -> Result<SqliteStore, CommandError> {
    Ok(SqliteStore::open(
        db_path,
        OpenMode::ReadWriteMigrate,
        StoreOptions::default(),
    )?)
}

/// Activities and idle periods of one session.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionTimeline {
    session: TrackingSession,
    activities: Vec<Activity>,
    idle_periods: Vec<IdlePeriod>,
}

/// Explicitly starts tracking.
#[tauri::command]
pub async fn start_tracking(state: State<'_, AppState>) -> Result<TrackingSession, CommandError> {
    let tracker = state.tracker.clone();
    blocking(move || Ok(tracker.start()?)).await
}

/// Explicitly stops tracking.
#[tauri::command]
pub async fn stop_tracking(state: State<'_, AppState>) -> Result<TrackingSession, CommandError> {
    let tracker = state.tracker.clone();
    blocking(move || Ok(tracker.stop()?)).await
}

/// Current tracker status (session and open segment).
#[tauri::command]
pub async fn get_status(state: State<'_, AppState>) -> Result<TrackerStatus, CommandError> {
    Ok(state.tracker.status())
}

/// Most recent sessions, newest first.
#[tauri::command]
pub async fn list_sessions(
    state: State<'_, AppState>,
    limit: Option<u32>,
) -> Result<Vec<TrackingSession>, CommandError> {
    let db: PathBuf = state.db_path.clone();
    let limit = limit
        .unwrap_or(DEFAULT_SESSION_LIMIT)
        .clamp(1, MAX_SESSION_LIMIT);
    blocking(move || Ok(open(&db)?.recent_sessions(limit)?)).await
}

/// Activities (privacy-filtered on read) and idle periods of a session.
#[tauri::command]
pub async fn get_session_timeline(
    state: State<'_, AppState>,
    session_id: i64,
) -> Result<SessionTimeline, CommandError> {
    let db = state.db_path.clone();
    blocking(move || {
        let store = open(&db)?;
        let id = SessionId(session_id);
        Ok(SessionTimeline {
            session: store.session(id)?,
            activities: store.activities(id)?,
            idle_periods: store.idle_periods(id)?,
        })
    })
    .await
}

/// Parses a `YYYY-MM-DD` calendar date.
fn parse_date(date: &str) -> Result<NaiveDate, CommandError> {
    NaiveDate::parse_from_str(date, "%Y-%m-%d").map_err(|_| {
        CommandError::InvalidInput(format!("invalid date {date:?}; expected YYYY-MM-DD"))
    })
}

/// The session this app is tracking, so its unsaved tail is shown up to now.
fn live_tail(status: TrackerStatus) -> Option<LiveTail> {
    let session = status.session?;
    let open_segment = status.current.map(|current| match current {
        CurrentSegment::Activity { started_at, .. } => (LiveSegmentKind::Activity, started_at),
        CurrentSegment::Idle { started_at, .. } => (LiveSegmentKind::Idle, started_at),
    });
    Some(LiveTail {
        session_id: session.id,
        open_segment,
    })
}

/// Totals, time per application and session timelines for one local calendar day
/// (`YYYY-MM-DD`, in the OS time zone). Read-only; see ADR-0006.
#[tauri::command]
pub async fn get_daily_dashboard(
    state: State<'_, AppState>,
    date: String,
) -> Result<DailyDashboard, CommandError> {
    let date = parse_date(&date)?;
    let db = state.db_path.clone();
    let tracker = state.tracker.clone();
    let gap_threshold = TimeDelta::from_std(state.config.gap_threshold())
        .map_err(|err| CommandError::Internal(err.to_string()))?;
    blocking(move || {
        let day = local_day_bounds(date, &Local)
            .map_err(|err| CommandError::InvalidInput(err.to_string()))?;
        let store = SqliteStore::open(&db, OpenMode::ReadOnly, StoreOptions::default())?;
        let records = store.day_records(day.start, day.end)?;
        // Status after the read: if the tracker switched segments in between, the new
        // segment is not in `records` and nothing is extended, so the live tail can
        // never stretch a segment the tracker has already closed.
        let live = live_tail(tracker.status());
        Ok(build_daily_dashboard(
            day,
            records,
            gap_threshold,
            live,
            Utc::now(),
        ))
    })
    .await
}

/// Sessions closed by startup recovery; returned once, then cleared.
#[tauri::command]
pub async fn take_recovered_sessions(
    state: State<'_, AppState>,
) -> Result<Vec<TrackingSession>, CommandError> {
    Ok(state.take_recovered())
}

/// Global title mode and privacy rules.
#[tauri::command]
pub async fn get_privacy_settings(
    state: State<'_, AppState>,
) -> Result<PrivacyPolicy, CommandError> {
    let db = state.db_path.clone();
    blocking(move || {
        Ok(worklog_core::ActivityStore::privacy_policy(&mut open(
            &db,
        )?)?)
    })
    .await
}

/// Sets the global title capture mode.
#[tauri::command]
pub async fn set_title_mode(
    state: State<'_, AppState>,
    mode: TitleCaptureMode,
) -> Result<PrivacyPolicy, CommandError> {
    let db = state.db_path.clone();
    blocking(move || {
        let mut store = open(&db)?;
        store.set_title_mode(mode)?;
        Ok(worklog_core::ActivityStore::privacy_policy(&mut store)?)
    })
    .await
}

/// Adds a privacy rule.
#[tauri::command]
pub async fn add_privacy_rule(
    state: State<'_, AppState>,
    match_kind: MatchKind,
    pattern: String,
    action: PrivacyAction,
) -> Result<PrivacyPolicy, CommandError> {
    let db = state.db_path.clone();
    blocking(move || {
        let rule = PrivacyRule::new(match_kind, &pattern, action)?;
        let mut store = open(&db)?;
        store.add_privacy_rule(&rule, chrono::Utc::now())?;
        Ok(worklog_core::ActivityStore::privacy_policy(&mut store)?)
    })
    .await
}

/// Enables or disables a privacy rule.
#[tauri::command]
pub async fn set_privacy_rule_enabled(
    state: State<'_, AppState>,
    id: i64,
    enabled: bool,
) -> Result<PrivacyPolicy, CommandError> {
    let db = state.db_path.clone();
    blocking(move || {
        let mut store = open(&db)?;
        store.set_privacy_rule_enabled(PrivacyRuleId(id), enabled)?;
        Ok(worklog_core::ActivityStore::privacy_policy(&mut store)?)
    })
    .await
}

/// Deletes a privacy rule.
#[tauri::command]
pub async fn delete_privacy_rule(
    state: State<'_, AppState>,
    id: i64,
) -> Result<PrivacyPolicy, CommandError> {
    let db = state.db_path.clone();
    blocking(move || {
        let mut store = open(&db)?;
        store.delete_privacy_rule(PrivacyRuleId(id))?;
        Ok(worklog_core::ActivityStore::privacy_policy(&mut store)?)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_date_accepts_iso_dates_only() {
        assert_eq!(
            parse_date("2026-12-07").unwrap(),
            NaiveDate::from_ymd_opt(2026, 12, 7).unwrap()
        );
        for bad in [
            "",
            "2026-13-01",
            "07-12-2026",
            "2026-12-07T00:00",
            "yesterday",
        ] {
            let err = parse_date(bad).unwrap_err();
            assert!(matches!(err, CommandError::InvalidInput(_)), "{bad}");
        }
    }

    #[test]
    fn live_tail_is_none_when_not_tracking() {
        assert_eq!(live_tail(TrackerStatus::default()), None);
    }
}
