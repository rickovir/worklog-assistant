//! Tauri commands. The UI never touches SQL: every command goes through the
//! `worklog-storage` repositories or the tracker handle.
//!
//! Blocking work (database, tracker round-trips) runs on a blocking worker thread so
//! the async runtime and the window stay responsive.

use std::path::{Path, PathBuf};

use chrono::{Local, NaiveDate, TimeDelta, TimeZone, Utc};
use serde::Serialize;
use tauri::{AppHandle, Manager, State};
use tauri_plugin_dialog::DialogExt;
use worklog_core::{
    Activity, DailyDashboard, DayRecords, IdlePeriod, LiveSegmentKind, LiveTail, MatchKind,
    PrivacyAction, PrivacyPolicy, PrivacyRule, PrivacyRuleId, SessionId, TitleCaptureMode,
    TrackingSession, build_daily_dashboard, local_day_bounds,
};
use worklog_exporter::{
    ActivityEventInput, ActivityInput, DateRange, EntryInput, ExportDays, ExportOptions,
    ProjectInfo, RepositoryInput, build_export, build_export_with_activity,
    build_export_with_entries, v1, write_export,
};
use worklog_storage::{DevelopmentActivity, EntriesSnapshot, OpenMode, SqliteStore, StoreOptions};
use worklog_tracker::{CurrentSegment, TrackerStatus};

use crate::error::CommandError;
use crate::state::AppState;

/// Default and maximum number of sessions returned by [`list_sessions`].
const DEFAULT_SESSION_LIMIT: u32 = 20;
const MAX_SESSION_LIMIT: u32 = 200;

pub(crate) async fn blocking<T, F>(work: F) -> Result<T, CommandError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, CommandError> + Send + 'static,
{
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|err| CommandError::Internal(format!("worker failed: {err}")))?
}

pub(crate) fn open(db_path: &Path) -> Result<SqliteStore, CommandError> {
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
pub(crate) fn parse_date(date: &str) -> Result<NaiveDate, CommandError> {
    NaiveDate::parse_from_str(date, "%Y-%m-%d").map_err(|_| {
        CommandError::InvalidInput(format!("invalid date {date:?}; expected YYYY-MM-DD"))
    })
}

/// The session this app is tracking, so its unsaved tail is shown up to now.
pub(crate) fn live_tail(status: TrackerStatus) -> Option<LiveTail> {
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
    let gap_threshold = gap_threshold(&state)?;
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

/// What an export wrote.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportResult {
    /// Absolute path of the written file.
    path: String,
    /// File size in bytes.
    bytes: u64,
    /// Local dates exported.
    day_count: u32,
    /// Distinct sessions exported.
    session_count: u32,
    /// Activity entries exported.
    activity_count: usize,
    /// `schemaVersion` written: "1.0", "1.1" with your approved entries, or "1.2" with
    /// your development activity too.
    schema_version: String,
    /// Approved entries written (0 without entries).
    entry_count: u32,
    /// Entries of the exported days still in draft: counted, not written (0 without
    /// entries).
    draft_count: u32,
    /// Approved entries written with a change since you decided (0 without entries).
    changed_count: u32,
    /// Your development events written (0 unless schema 1.2).
    event_count: usize,
}

/// The result of writing `document` to `path` (`bytes` long).
fn export_result(path: &Path, bytes: u64, document: &v1::ExportDocument) -> ExportResult {
    let entries = document.summary.entries.unwrap_or_default();
    ExportResult {
        path: path.display().to_string(),
        bytes,
        day_count: document.summary.day_count,
        session_count: document.summary.session_count,
        activity_count: document
            .days
            .iter()
            .flat_map(|d| &d.timeline)
            .filter(|e| matches!(e, v1::TimelineEntry::Activity { .. }))
            .count(),
        schema_version: document.schema_version.clone(),
        entry_count: entries.approved_count,
        draft_count: entries.draft_count,
        changed_count: entries.changed_count,
        event_count: document
            .days
            .iter()
            .filter_map(|d| d.activity.as_ref())
            .map(Vec::len)
            .sum(),
    }
}

/// What an export file holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Contents {
    /// Recorded activity only (schema 1.0).
    Records,
    /// With your approved entries (schema 1.1).
    Entries,
    /// With your approved entries and development activity (schema 1.2).
    EntriesAndActivity,
}

impl Contents {
    /// Development activity is written only with entries (the dialog's switch is
    /// nested under "Include approved entries").
    const fn from_flags(include_entries: bool, include_activity: bool) -> Self {
        match (include_entries, include_activity) {
            (false, _) => Self::Records,
            (true, false) => Self::Entries,
            (true, true) => Self::EntriesAndActivity,
        }
    }
}

/// Moves an entries snapshot into the exporter's input: the records and policy, your
/// decisions with their change codes, linked kinds and projects, and your development
/// activity when it was read.
fn entry_input(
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
fn activity_input(activity: DevelopmentActivity) -> ActivityInput {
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

/// Reads `days` from `store` in one snapshot and builds the export document: schema
/// 1.0 exactly as before for [`Contents::Records`], 1.1 with your approved entries
/// (ADR-0019), or 1.2 with your development activity too (Stage 12).
fn build_document<Tz: TimeZone>(
    store: &SqliteStore,
    days: &ExportDays,
    tz: &Tz,
    options: &ExportOptions,
    contents: Contents,
) -> Result<v1::ExportDocument, CommandError> {
    if contents == Contents::EntriesAndActivity {
        let snapshot = store.entries_snapshot_with_activity(days.windows())?;
        let (records, policy, input, activity) = entry_input(snapshot);
        Ok(build_export_with_activity(
            days,
            tz,
            &records,
            &policy,
            options,
            &input,
            &activity.unwrap_or_default(),
        ))
    } else if contents == Contents::Entries {
        let (records, policy, input, _) = entry_input(store.entries_snapshot(days.windows())?);
        Ok(build_export_with_entries(
            days, tz, &records, &policy, options, &input,
        ))
    } else {
        let snapshot = store.export_snapshot(days.start(), days.end())?;
        Ok(build_export(
            days,
            tz,
            &snapshot.records,
            &snapshot.policy,
            options,
        ))
    }
}

/// Suggested file name for the Save dialog.
fn suggested_file_name(range: DateRange) -> String {
    if range.start() == range.end() {
        format!("worklog-{}.json", range.start())
    } else {
        format!("worklog-{}_to_{}.json", range.start(), range.end())
    }
}

pub(crate) fn gap_threshold(state: &AppState) -> Result<TimeDelta, CommandError> {
    TimeDelta::from_std(state.config.gap_threshold())
        .map_err(|err| CommandError::Internal(err.to_string()))
}

/// Exports the local dates `startDate..=endDate` (at most 31) to a JSON file chosen in
/// the native Save dialog (ADR-0007). Returns `null` when the dialog is cancelled.
///
/// The path comes from the dialog on the Rust side, never from the webview. The database
/// is opened read-only and read in one snapshot; the file is written atomically.
///
/// With `includeEntries` the file also holds your approved entries (schema 1.1,
/// ADR-0019); without it the file is schema 1.0, exactly as before. With
/// `includeActivity` as well it also holds your development activity (schema 1.2,
/// Stage 12); `includeActivity` without `includeEntries` changes nothing.
#[tauri::command]
pub async fn export_json(
    app: AppHandle,
    state: State<'_, AppState>,
    start_date: String,
    end_date: String,
    include_entries: bool,
    include_activity: bool,
) -> Result<Option<ExportResult>, CommandError> {
    let contents = Contents::from_flags(include_entries, include_activity);
    let range = DateRange::new(parse_date(&start_date)?, parse_date(&end_date)?)?;
    let db = state.db_path.clone();
    let gap_threshold = gap_threshold(&state)?;
    blocking(move || {
        let mut dialog = app
            .dialog()
            .file()
            .set_title("Export activity as JSON")
            .add_filter("JSON", &["json"])
            .set_file_name(suggested_file_name(range));
        if let Some(window) = app.get_webview_window("main") {
            dialog = dialog.set_parent(&window);
        }
        let Some(choice) = dialog.blocking_save_file() else {
            return Ok(None);
        };
        let path = choice
            .into_path()
            .map_err(|err| CommandError::Internal(format!("unusable file location: {err}")))?;

        let days = range.resolve(&Local)?;
        let store = SqliteStore::open(&db, OpenMode::ReadOnly, StoreOptions::default())?;
        let options = ExportOptions {
            time_zone_name: iana_time_zone::get_timezone().ok(),
            gap_threshold,
            generated_at: Utc::now(),
            generator_version: app.package_info().version.to_string(),
        };
        let document = build_document(&store, &days, &Local, &options, contents)?;
        let bytes = write_export(&document, &path)?;
        Ok(Some(export_result(&path, bytes, &document)))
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
    fn suggested_file_names_name_the_dates() {
        let day = NaiveDate::from_ymd_opt(2026, 12, 7).unwrap();
        assert_eq!(
            suggested_file_name(DateRange::single(day)),
            "worklog-2026-12-07.json"
        );
        let range = DateRange::new(NaiveDate::from_ymd_opt(2026, 12, 1).unwrap(), day).unwrap();
        assert_eq!(
            suggested_file_name(range),
            "worklog-2026-12-01_to_2026-12-07.json"
        );
    }

    #[test]
    fn export_ranges_are_validated_as_invalid_input() {
        let start = NaiveDate::from_ymd_opt(2026, 12, 1).unwrap();
        for end in [
            NaiveDate::from_ymd_opt(2026, 11, 30).unwrap(),
            NaiveDate::from_ymd_opt(2027, 1, 1).unwrap(),
        ] {
            let err = CommandError::from(DateRange::new(start, end).unwrap_err());
            assert!(matches!(err, CommandError::InvalidInput(_)), "{err}");
        }
    }

    mod export {
        use chrono::DateTime;
        use worklog_core::{
            ActivityDetails, ActivityStore, NewSegment, SegmentUpdate, SessionStatus, TitleState,
        };
        use worklog_correlation::{ActivityCategory, RowRef, Slice, UnobservedRange};
        use worklog_exporter::to_json;
        use worklog_storage::{EntryFields, ReviewDay};

        use super::*;

        fn utc(s: &str) -> DateTime<Utc> {
            s.parse().unwrap()
        }

        fn options() -> ExportOptions {
            ExportOptions {
                time_zone_name: Some("UTC".into()),
                gap_threshold: TimeDelta::minutes(5),
                generated_at: utc("2026-12-07T12:00:00Z"),
                generator_version: "test".into(),
            }
        }

        fn day() -> ExportDays {
            DateRange::single(NaiveDate::from_ymd_opt(2026, 12, 7).unwrap())
                .resolve(&Utc)
                .unwrap()
        }

        /// A finished session on 2026-12-07 (UTC) with two activities, an approved
        /// entry on the first one in project "Worklog", an approved unobserved entry
        /// and a draft on the second activity. Another project is never used.
        fn store_with_entries() -> SqliteStore {
            let now = utc("2026-12-07T12:00:00Z");
            let mut store = SqliteStore::open_in_memory().unwrap();
            let session = store.start_session(utc("2026-12-07T02:00:00Z")).unwrap();
            let mut open = None;
            for (at, name) in [
                ("2026-12-07T02:00:00Z", "Code.exe"),
                ("2026-12-07T02:20:00Z", "Teams.exe"),
            ] {
                open = store
                    .apply_update(&SegmentUpdate {
                        session_id: session.id,
                        heartbeat_at: utc(at),
                        extend: open.map(|o| (o, utc(at))),
                        discard: None,
                        open: Some((
                            NewSegment::Activity(ActivityDetails {
                                pid: Some(1),
                                process_name: Some(name.into()),
                                executable_path: None,
                                window_title: Some(format!("{name} window")),
                                title_state: TitleState::Full,
                            }),
                            utc(at),
                        )),
                    })
                    .unwrap();
            }
            store
                .finish_session(
                    session.id,
                    utc("2026-12-07T02:30:00Z"),
                    SessionStatus::Stopped,
                    open.map(|o| (o, utc("2026-12-07T02:30:00Z"))),
                )
                .unwrap();
            let project = store.create_project_with("Worklog", None, now).unwrap();
            store.create_project_with("Unused", None, now).unwrap();

            let days = day();
            let review_day = ReviewDay {
                day: days.windows()[0],
                time_zone: "UTC".into(),
                utc_offset_minutes: 0,
                gap_threshold: TimeDelta::minutes(5),
                live: None,
                now,
            };
            let rows = store
                .export_snapshot(days.start(), days.end())
                .unwrap()
                .records
                .activities;
            let slice = |i: usize| Slice {
                source: RowRef::Activity(rows[i].id),
                start: rows[i].started_at,
                end: rows[i].ended_at,
            };
            let observed = store
                .allocate_ranges(
                    &review_day,
                    &[slice(0)],
                    &EntryFields {
                        project: Some(project),
                        category: Some(ActivityCategory::Development),
                        note: Some("Export command".into()),
                    },
                )
                .unwrap();
            let added = store
                .add_unobserved_time(
                    &review_day,
                    UnobservedRange {
                        start: utc("2026-12-07T05:00:00Z"),
                        end: utc("2026-12-07T05:30:00Z"),
                    },
                    &EntryFields {
                        project: None,
                        category: Some(ActivityCategory::MeetingDiscussion),
                        note: None,
                    },
                )
                .unwrap();
            store
                .allocate_ranges(
                    &review_day,
                    &[slice(1)],
                    &EntryFields {
                        project: None,
                        category: Some(ActivityCategory::MeetingDiscussion),
                        note: Some("draft".into()),
                    },
                )
                .unwrap();
            store.approve_allocations(&[observed, added], now).unwrap();
            store
        }

        #[test]
        fn without_entries_the_file_is_schema_1_0_exactly_as_before() {
            let store = store_with_entries();
            let days = day();
            let document =
                build_document(&store, &days, &Utc, &options(), Contents::Records).unwrap();
            let snapshot = store.export_snapshot(days.start(), days.end()).unwrap();
            let before = build_export(&days, &Utc, &snapshot.records, &snapshot.policy, &options());
            assert_eq!(to_json(&document).unwrap(), to_json(&before).unwrap());
            assert_eq!(document.schema_version, v1::SCHEMA_VERSION);
            assert!(document.summary.entries.is_none());
            assert!(document.projects.is_none());

            let result = export_result(Path::new("out.json"), 42, &document);
            assert_eq!(result.schema_version, "1.0");
            assert_eq!(
                (result.entry_count, result.draft_count, result.changed_count),
                (0, 0, 0)
            );
            assert_eq!(result.activity_count, 2);
            assert_eq!(
                (result.day_count, result.session_count, result.bytes),
                (1, 1, 42)
            );
        }

        #[test]
        fn with_entries_the_file_is_schema_1_1_and_the_result_counts_them() {
            let store = store_with_entries();
            let days = day();
            let document =
                build_document(&store, &days, &Utc, &options(), Contents::Entries).unwrap();
            assert_eq!(document.schema_version, v1::SCHEMA_VERSION_1_1);

            // The 1.0 part is what the export without entries writes.
            let without =
                build_document(&store, &days, &Utc, &options(), Contents::Records).unwrap();
            assert_eq!(
                document.summary.session_count,
                without.summary.session_count
            );
            assert_eq!(document.sessions, without.sessions);

            let projects: Vec<_> = document
                .projects
                .iter()
                .flatten()
                .map(|p| p.name.as_str())
                .collect();
            assert_eq!(projects, ["Worklog"]);

            let result = export_result(Path::new("out.json"), 7, &document);
            assert_eq!(result.schema_version, "1.1");
            assert_eq!(result.entry_count, 2);
            assert_eq!(result.draft_count, 1);
            assert_eq!(result.changed_count, 0);
            assert_eq!(result.activity_count, 2);
        }

        /// [`store_with_entries`] plus a commit of yours at 02:05 in a clone of
        /// `scm.example.com/team/worklog`, with a body and a changed file.
        fn store_with_activity() -> SqliteStore {
            use std::collections::{BTreeMap, BTreeSet};
            use worklog_evidence::{
                Actor, Body, CloneSighting, CommitAttributes, CommitFacts, CommitSha, Email,
                EmailIdentity, EvidenceAttributes, EvidenceItem, EvidenceRevision, FileChange,
                IdentitySet, IdentitySource, LocalClone, RemoteRepositoryKey, RevisionDraft,
            };
            use worklog_storage::NewEvidenceSource;

            let now = utc("2026-12-07T12:00:00Z");
            let mut store = store_with_entries();
            let git = store
                .add_evidence_source(&NewEvidenceSource::local_git(), now)
                .unwrap();
            let run = store.start_sync_run(git, now).unwrap();
            let remote =
                RemoteRepositoryKey::from_remote_url("https://scm.example.com/team/worklog")
                    .unwrap();
            let clone = LocalClone::new(
                r"C:\src\worklog",
                r"C:\src\worklog\.git",
                BTreeSet::new(),
                BTreeMap::from([("origin".to_owned(), remote)]),
            )
            .unwrap();
            store.upsert_local_clone(&clone, now).unwrap();
            let identities = IdentitySet::new(vec![EmailIdentity {
                email: Email::parse("me@example.com").unwrap(),
                source: IdentitySource::GlobalGitConfig,
                enabled: true,
            }]);
            let at = utc("2026-12-07T02:05:00Z");
            let sha = CommitSha::parse(&"a1".repeat(20)).unwrap();
            let facts = CommitFacts {
                author_email: "me@example.com".into(),
                author_name: "Me".into(),
                committer_email: "me@example.com".into(),
                committer_name: "Me".into(),
                parents: vec![],
                authored_at: at,
                committed_at: at,
                subject: "PROJ-7 Export development activity".into(),
                body: Some(Body::try_from("private body".to_owned()).unwrap()),
                files: vec![FileChange {
                    path: "src/private_path.rs".into(),
                    lines_added: Some(3),
                    lines_removed: Some(1),
                }],
            };
            let commit = EvidenceRevision::new(
                EvidenceItem::commit(&sha),
                RevisionDraft {
                    occurred_at: at,
                    repository: None,
                    url: None,
                    actor: Actor::Me,
                    attributes: EvidenceAttributes::Commit(
                        CommitAttributes::from_facts(&identities, facts).unwrap(),
                    ),
                },
            )
            .unwrap();
            store
                .record_commit(
                    git,
                    run,
                    &commit,
                    &CloneSighting {
                        commit: sha,
                        clone: clone.id().clone(),
                        ref_name: "refs/heads/main".into(),
                        seen_at: now,
                    },
                )
                .unwrap();
            store
        }

        #[test]
        fn with_activity_the_file_is_schema_1_2_and_the_result_counts_events() {
            let store = store_with_activity();
            let days = day();
            let document = build_document(
                &store,
                &days,
                &Utc,
                &options(),
                Contents::EntriesAndActivity,
            )
            .unwrap();
            assert_eq!(document.schema_version, v1::SCHEMA_VERSION_1_2);
            let events = document.days[0].activity.as_ref().unwrap();
            assert_eq!(events.len(), 1);
            assert_eq!(events[0].short_sha.as_deref(), Some("a1a1a1a"));
            assert_eq!(events[0].ticket_keys, ["PROJ-7"]);
            let repositories = document.repositories.as_ref().unwrap();
            assert_eq!(repositories[0].path.as_deref(), Some("team/worklog"));
            let text = String::from_utf8(to_json(&document).unwrap()).unwrap();
            for leaked in ["scm.example.com", "private", r"C:\\src", "a1a1a1a1"] {
                assert!(!text.contains(leaked), "{leaked} leaked");
            }

            // The 1.1 part is what the export with entries only writes.
            let entries =
                build_document(&store, &days, &Utc, &options(), Contents::Entries).unwrap();
            assert!(entries.days[0].activity.is_none());
            assert_eq!(entries.schema_version, v1::SCHEMA_VERSION_1_1);
            assert_eq!(document.sessions, entries.sessions);

            let result = export_result(Path::new("out.json"), 9, &document);
            assert_eq!(result.schema_version, "1.2");
            assert_eq!(result.event_count, 1);
            assert_eq!(result.entry_count, 2);
            assert_eq!(
                export_result(Path::new("out.json"), 9, &entries).event_count,
                0
            );
        }

        #[test]
        fn activity_is_written_only_with_entries() {
            assert_eq!(Contents::from_flags(false, true), Contents::Records);
            assert_eq!(Contents::from_flags(false, false), Contents::Records);
            assert_eq!(Contents::from_flags(true, false), Contents::Entries);
            assert_eq!(
                Contents::from_flags(true, true),
                Contents::EntriesAndActivity
            );
        }

        #[test]
        fn entry_input_moves_every_snapshot_field() {
            let store = store_with_entries();
            let days = day();
            let snapshot = store.entries_snapshot(days.windows()).unwrap();
            let expected = snapshot.clone();
            let (records, policy, input, activity) = entry_input(snapshot);
            assert_eq!(activity, None, "not read without the switch");
            assert_eq!(records, expected.records);
            assert_eq!(policy, expected.policy);
            assert_eq!(input.allocations, expected.allocations);
            assert_eq!(input.allocations.len(), 3);
            assert_eq!(input.changes, expected.changes);
            assert_eq!(input.evidence_kinds, expected.evidence_kinds);
            let projects: Vec<_> = input
                .projects
                .iter()
                .map(|p| (p.id, p.name.as_str(), p.archived))
                .collect();
            let want: Vec<_> = expected
                .projects
                .iter()
                .map(|p| (p.id, p.name.as_str(), p.archived))
                .collect();
            assert_eq!(projects, want);
            assert_eq!(projects.len(), 2);
        }
    }

    #[test]
    fn live_tail_is_none_when_not_tracking() {
        assert_eq!(live_tail(TrackerStatus::default()), None);
    }
}
