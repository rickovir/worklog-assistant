//! Scenario tests for the tracking engine against a real (in-memory or temp-file) SQLite
//! store, with an explicit clock so every timestamp is deterministic.
#![expect(clippy::unwrap_used, reason = "test helpers fail loudly")]

use std::path::PathBuf;

use chrono::{DateTime, Duration, Utc};
use worklog_core::{
    Activity, ActivityStore, ForegroundWindow, IdlePeriod, IdleReason, MatchKind, OpenSegment,
    PrivacyAction, PrivacyPolicy, PrivacyRule, ProcessInfo, SegmentUpdate, SessionId,
    SessionStatus, StoreError, TitleState, TrackerConfig, TrackingSession,
};
use worklog_storage::{OpenMode, SqliteStore, StoreOptions};
use worklog_tracker::{Engine, EngineError, Observation};

fn t(seconds: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(1_800_000_000, 0).unwrap() + Duration::seconds(seconds)
}

fn window(name: &str, title: &str) -> ForegroundWindow {
    ForegroundWindow {
        process: ProcessInfo {
            pid: 4242,
            name: Some(name.into()),
            executable_path: Some(PathBuf::from(format!(r"C:\Apps\{name}"))),
        },
        title: Some(title.into()),
    }
}

/// A sample with the given foreground window and last input `input` seconds after T0.
fn obs(at: i64, w: &ForegroundWindow, input: i64) -> Observation {
    Observation {
        at: t(at),
        foreground: Some(w.clone()),
        last_input_at: Some(t(input)),
        locked: false,
    }
}

fn locked(at: i64, w: &ForegroundWindow, input: i64) -> Observation {
    Observation {
        locked: true,
        ..obs(at, w, input)
    }
}

/// Feeds an observation every 2 s from `from` to `to` inclusive, with input "now"
/// (`input = None`) or fixed.
fn run<S: ActivityStore>(
    engine: &mut Engine<S>,
    from: i64,
    to: i64,
    w: &ForegroundWindow,
    input: Option<i64>,
) {
    let mut at = from;
    while at <= to {
        engine.observe(&obs(at, w, input.unwrap_or(at))).unwrap();
        at += 2;
    }
}

fn engine() -> Engine<SqliteStore> {
    Engine::new(
        SqliteStore::open_in_memory().unwrap(),
        TrackerConfig::default(),
    )
}

fn spans_a(activities: &[Activity]) -> Vec<(i64, i64, Option<String>)> {
    activities
        .iter()
        .map(|a| {
            (
                secs(a.started_at),
                secs(a.ended_at),
                a.details.process_name.clone(),
            )
        })
        .collect()
}

fn spans_i(idle: &[IdlePeriod]) -> Vec<(i64, i64, IdleReason)> {
    idle.iter()
        .map(|i| (secs(i.started_at), secs(i.ended_at), i.reason))
        .collect()
}

fn secs(at: DateTime<Utc>) -> i64 {
    (at - t(0)).num_seconds()
}

/// Every activity and idle period of the session, sorted, must not overlap.
fn assert_no_overlap(store: &SqliteStore, session: SessionId) {
    let mut spans: Vec<(i64, i64)> = store
        .activities(session)
        .unwrap()
        .iter()
        .map(|a| (secs(a.started_at), secs(a.ended_at)))
        .chain(
            store
                .idle_periods(session)
                .unwrap()
                .iter()
                .map(|i| (secs(i.started_at), secs(i.ended_at))),
        )
        .collect();
    spans.sort_unstable();
    for pair in spans.windows(2) {
        assert!(
            pair[0].1 <= pair[1].0,
            "overlap between {:?} and {:?}",
            pair[0],
            pair[1]
        );
    }
}

fn finish(engine: &mut Engine<SqliteStore>, at: i64) -> TrackingSession {
    engine.stop(t(at)).unwrap()
}

#[test]
fn engine_never_tracks_without_an_explicit_start() {
    let mut engine = engine();
    let code = window("Code.exe", "main.rs");
    assert!(matches!(
        engine.observe(&obs(0, &code, 0)),
        Err(EngineError::NotRunning)
    ));
    assert!(engine.store().recent_sessions(10).unwrap().is_empty());
    assert!(engine.status().session.is_none());
}

#[test]
fn polling_the_same_window_extends_one_activity() {
    let mut engine = engine();
    let code = window("Code.exe", "main.rs");
    let session = engine.start(t(0)).unwrap();
    run(&mut engine, 0, 100, &code, None);
    finish(&mut engine, 101);

    let activities = engine.store().activities(session.id).unwrap();
    assert_eq!(
        spans_a(&activities),
        vec![(0, 101, Some("Code.exe".into()))]
    );
    assert_eq!(
        activities[0].details.window_title.as_deref(),
        Some("main.rs")
    );
}

#[test]
fn open_activity_is_checkpointed_every_thirty_seconds() {
    let mut engine = engine();
    let code = window("Code.exe", "main.rs");
    let session = engine.start(t(0)).unwrap();
    run(&mut engine, 0, 64, &code, None);

    let activities = engine.store().activities(session.id).unwrap();
    assert_eq!(secs(activities[0].ended_at), 60, "last checkpoint at 60 s");
    assert_eq!(
        secs(
            engine
                .store()
                .session(session.id)
                .unwrap()
                .last_heartbeat_at
        ),
        60
    );
}

#[test]
fn switching_window_or_title_starts_a_new_activity_at_the_switch() {
    let mut engine = engine();
    let session = engine.start(t(0)).unwrap();
    run(&mut engine, 0, 20, &window("Code.exe", "main.rs"), None);
    run(&mut engine, 22, 40, &window("Code.exe", "lib.rs"), None);
    run(&mut engine, 42, 50, &window("chrome.exe", "Jira"), None);
    finish(&mut engine, 51);

    let activities = engine.store().activities(session.id).unwrap();
    assert_eq!(
        spans_a(&activities),
        vec![
            (0, 22, Some("Code.exe".into())),
            (22, 42, Some("Code.exe".into())),
            (42, 51, Some("chrome.exe".into())),
        ]
    );
}

#[test]
fn inactivity_starts_at_the_last_input_and_ends_at_the_next_input() {
    let mut engine = engine();
    let code = window("Code.exe", "main.rs");
    let session = engine.start(t(0)).unwrap();
    run(&mut engine, 0, 10, &code, None); // input until 10 s
    run(&mut engine, 12, 420, &code, Some(10)); // no input; threshold reached at 310 s
    run(&mut engine, 422, 440, &code, Some(421)); // user back at 421 s
    finish(&mut engine, 441);

    let store = engine.store();
    assert_eq!(
        spans_a(&store.activities(session.id).unwrap()),
        vec![
            (0, 10, Some("Code.exe".into())),
            (421, 441, Some("Code.exe".into())),
        ]
    );
    assert_eq!(
        spans_i(&store.idle_periods(session.id).unwrap()),
        vec![(10, 421, IdleReason::Inactivity)]
    );
    assert_no_overlap(store, session.id);
}

#[test]
fn inactivity_never_overlaps_an_activity_that_started_after_the_last_input() {
    let mut engine = engine();
    let session = engine.start(t(0)).unwrap();
    run(&mut engine, 0, 50, &window("Code.exe", "a"), None);
    // A window pops up at 52 s without any input after 50 s.
    run(
        &mut engine,
        52,
        360,
        &window("popup.exe", "Update"),
        Some(50),
    );
    finish(&mut engine, 361);

    let store = engine.store();
    // The popup activity shrank to zero length and was discarded; idle starts where it began.
    assert_eq!(
        spans_a(&store.activities(session.id).unwrap()),
        vec![(0, 52, Some("Code.exe".into()))]
    );
    assert_eq!(
        spans_i(&store.idle_periods(session.id).unwrap()),
        vec![(52, 361, IdleReason::Inactivity)]
    );
    assert_no_overlap(store, session.id);
}

#[test]
fn locked_workstation_is_one_locked_idle_period_even_past_the_threshold() {
    let mut engine = engine();
    let code = window("Code.exe", "main.rs");
    let session = engine.start(t(0)).unwrap();
    run(&mut engine, 0, 20, &code, None);
    let mut at = 22;
    while at <= 900 {
        engine.observe(&locked(at, &code, 20)).unwrap();
        at += 2;
    }
    run(&mut engine, 902, 910, &code, Some(901));
    finish(&mut engine, 911);

    let store = engine.store();
    assert_eq!(
        spans_a(&store.activities(session.id).unwrap()),
        vec![
            (0, 22, Some("Code.exe".into())),
            (902, 911, Some("Code.exe".into())),
        ]
    );
    assert_eq!(
        spans_i(&store.idle_periods(session.id).unwrap()),
        vec![(22, 902, IdleReason::Locked)]
    );
    assert_no_overlap(store, session.id);
}

#[test]
fn inactivity_after_unlock_keeps_the_lock_period_intact() {
    let mut engine = engine();
    let code = window("Code.exe", "main.rs");
    let session = engine.start(t(0)).unwrap();
    run(&mut engine, 0, 10, &code, None);
    let mut at = 12;
    while at <= 400 {
        engine.observe(&locked(at, &code, 10)).unwrap();
        at += 2;
    }
    // Unlocked, but the last input the OS reports is still old.
    run(&mut engine, 402, 410, &code, Some(10));
    finish(&mut engine, 411);

    let idle = spans_i(&engine.store().idle_periods(session.id).unwrap());
    assert_eq!(
        idle,
        vec![
            (12, 402, IdleReason::Locked),
            (402, 411, IdleReason::Inactivity)
        ]
    );
    assert_no_overlap(engine.store(), session.id);
}

#[test]
fn sleep_gap_is_never_recorded_and_closes_at_the_last_observation() {
    let mut engine = engine();
    let code = window("Code.exe", "main.rs");
    let session = engine.start(t(0)).unwrap();
    run(&mut engine, 0, 30, &code, None);
    // Machine sleeps for an hour; same window on wake.
    run(&mut engine, 3630, 3640, &code, None);
    finish(&mut engine, 3641);

    let store = engine.store();
    assert_eq!(
        spans_a(&store.activities(session.id).unwrap()),
        vec![
            (0, 30, Some("Code.exe".into())),
            (3630, 3641, Some("Code.exe".into())),
        ]
    );
    assert!(
        store.idle_periods(session.id).unwrap().is_empty(),
        "sleep is neither activity nor idle"
    );
}

#[test]
fn idle_after_wake_never_starts_before_the_gap_ended() {
    let mut engine = engine();
    let code = window("Code.exe", "main.rs");
    let session = engine.start(t(0)).unwrap();
    run(&mut engine, 0, 30, &code, None);
    // Wake at 4000 s with no input since 30 s: idle immediately, but from 4000 s.
    run(&mut engine, 4000, 4010, &code, Some(30));
    finish(&mut engine, 4011);

    let store = engine.store();
    assert_eq!(
        spans_a(&store.activities(session.id).unwrap()),
        vec![(0, 30, Some("Code.exe".into()))]
    );
    assert_eq!(
        spans_i(&store.idle_periods(session.id).unwrap()),
        vec![(4000, 4011, IdleReason::Inactivity)]
    );
}

#[test]
fn stop_after_a_gap_ends_the_session_at_the_last_observation() {
    let mut engine = engine();
    let session = engine.start(t(0)).unwrap();
    run(&mut engine, 0, 30, &window("Code.exe", "main.rs"), None);
    let stopped = finish(&mut engine, 5000);
    assert_eq!(stopped.ended_at, Some(t(30)));
    assert_eq!(
        engine.store().session(session.id).unwrap().ended_at,
        Some(t(30))
    );
}

#[test]
fn clock_going_backwards_never_creates_overlapping_segments() {
    let mut engine = engine();
    let session = engine.start(t(0)).unwrap();
    run(&mut engine, 0, 100, &window("Code.exe", "a"), None);
    // Clock jumps back 40 s; samples are dropped until it passes 100 s again.
    run(&mut engine, 60, 110, &window("chrome.exe", "b"), None);
    finish(&mut engine, 111);

    let store = engine.store();
    assert_eq!(
        spans_a(&store.activities(session.id).unwrap()),
        vec![
            (0, 100, Some("Code.exe".into())),
            (100, 111, Some("chrome.exe".into())),
        ]
    );
    assert_no_overlap(store, session.id);
}

#[test]
fn privacy_rules_apply_before_persistence_and_reload_at_checkpoints() {
    let mut store = SqliteStore::open_in_memory().unwrap();
    let rule = PrivacyRule::new(MatchKind::ProcessName, "keepass", PrivacyAction::Exclude).unwrap();
    store.add_privacy_rule(&rule, t(0)).unwrap();
    let mut engine = Engine::new(store, TrackerConfig::default());
    let session = engine.start(t(0)).unwrap();

    run(
        &mut engine,
        0,
        10,
        &window("KeePass.exe", "Bank vault"),
        None,
    );
    run(
        &mut engine,
        12,
        20,
        &window("Slack.exe", "DM with Alex"),
        None,
    );
    // Added mid-session; takes effect at the next checkpoint (30 s).
    let redact = PrivacyRule::new(
        MatchKind::TitleContains,
        "dm with",
        PrivacyAction::RedactTitle,
    )
    .unwrap();
    engine.store_mut().add_privacy_rule(&redact, t(21)).unwrap();
    run(
        &mut engine,
        22,
        40,
        &window("Slack.exe", "DM with Sam"),
        None,
    );
    finish(&mut engine, 41);

    // Delete every rule: the read-time filter now keeps everything, so what we read is
    // exactly what was persisted.
    for rule in engine.store_mut().privacy_policy().unwrap().rules {
        engine
            .store_mut()
            .delete_privacy_rule(rule.id.unwrap())
            .unwrap();
    }
    let activities = engine.store().activities(session.id).unwrap();
    assert_eq!(activities[0].details.title_state, TitleState::Excluded);
    assert_eq!(activities[0].details.process_name, None);
    assert!(
        activities
            .iter()
            .all(|a| a.details.window_title.is_none() || a.details.title_state == TitleState::Full)
    );
    let last = activities.last().unwrap();
    assert_eq!(last.details.process_name.as_deref(), Some("Slack.exe"));
    assert_eq!(last.details.title_state, TitleState::Redacted);
    assert_eq!(last.details.window_title, None);
}

#[test]
fn redacted_title_mode_never_persists_titles() {
    let mut store = SqliteStore::open_in_memory().unwrap();
    store
        .set_title_mode(worklog_core::TitleCaptureMode::Redacted)
        .unwrap();
    let mut engine = Engine::new(store, TrackerConfig::default());
    let session = engine.start(t(0)).unwrap();
    run(
        &mut engine,
        0,
        10,
        &window("Code.exe", "secret-project.rs"),
        None,
    );
    finish(&mut engine, 11);
    let activities = engine.store().activities(session.id).unwrap();
    assert_eq!(activities[0].details.title_state, TitleState::Redacted);
    assert_eq!(activities[0].details.window_title, None);
}

/// Store wrapper that fails the next `apply_update` with `SQLITE_BUSY`.
struct FlakyStore {
    inner: SqliteStore,
    fail_next: bool,
}

impl ActivityStore for FlakyStore {
    fn start_session(&mut self, at: DateTime<Utc>) -> Result<TrackingSession, StoreError> {
        self.inner.start_session(at)
    }
    fn apply_update(&mut self, update: &SegmentUpdate) -> Result<Option<OpenSegment>, StoreError> {
        if std::mem::take(&mut self.fail_next) {
            return Err(StoreError::Busy);
        }
        self.inner.apply_update(update)
    }
    fn finish_session(
        &mut self,
        id: SessionId,
        at: DateTime<Utc>,
        status: SessionStatus,
        close: Option<(OpenSegment, DateTime<Utc>)>,
    ) -> Result<(), StoreError> {
        self.inner.finish_session(id, at, status, close)
    }
    fn privacy_policy(&mut self) -> Result<PrivacyPolicy, StoreError> {
        self.inner.privacy_policy()
    }
    fn recover_interrupted_sessions(
        &mut self,
        before: DateTime<Utc>,
    ) -> Result<Vec<TrackingSession>, StoreError> {
        self.inner.recover_interrupted_sessions(before)
    }
}

#[test]
fn busy_database_keeps_state_and_retries_the_transition_next_tick() {
    let store = FlakyStore {
        inner: SqliteStore::open_in_memory().unwrap(),
        fail_next: false,
    };
    let mut engine = Engine::new(store, TrackerConfig::default());
    let session = engine.start(t(0)).unwrap();
    run(&mut engine, 0, 10, &window("Code.exe", "a"), None);

    engine.store_mut().fail_next = true;
    let result = engine.observe(&obs(12, &window("chrome.exe", "b"), 12));
    assert!(matches!(result, Err(EngineError::Store(StoreError::Busy))));
    assert!(engine.is_running());
    run(&mut engine, 14, 20, &window("chrome.exe", "b"), None);
    engine.stop(t(21)).unwrap();

    let activities = engine.store().inner.activities(session.id).unwrap();
    assert_eq!(
        spans_a(&activities),
        vec![
            (0, 14, Some("Code.exe".into())),
            (14, 21, Some("chrome.exe".into())),
        ]
    );
}

#[test]
fn session_recovered_by_another_instance_stops_this_engine() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lost.db");
    let open =
        || SqliteStore::open(&db, OpenMode::ReadWriteMigrate, StoreOptions::default()).unwrap();
    let mut engine = Engine::new(open(), TrackerConfig::default());
    let session = engine.start(t(0)).unwrap();
    run(&mut engine, 0, 10, &window("Code.exe", "a"), None);

    // Another instance decides the session is abandoned.
    open().recover_interrupted_sessions(t(1000)).unwrap();

    let mut result = Ok(false);
    let mut at = 12;
    while result.is_ok() && at < 100 {
        result = engine.observe(&obs(at, &window("chrome.exe", "b"), at));
        at += 2;
    }
    assert!(matches!(result, Err(EngineError::SessionLost)));
    assert!(!engine.is_running());
    assert_eq!(
        open().session(session.id).unwrap().status,
        SessionStatus::Interrupted
    );
}

#[test]
fn mixed_day_never_overlaps_and_covers_only_observed_time() {
    let mut engine = engine();
    let code = window("Code.exe", "main.rs");
    let chrome = window("chrome.exe", "Jira");
    let session = engine.start(t(0)).unwrap();
    run(&mut engine, 0, 120, &code, None);
    run(&mut engine, 122, 200, &chrome, None);
    run(&mut engine, 202, 600, &chrome, Some(200)); // idle from 200
    let mut at = 602;
    while at <= 700 {
        engine.observe(&locked(at, &chrome, 200)).unwrap();
        at += 2;
    }
    run(&mut engine, 702, 760, &code, None);
    run(&mut engine, 9000, 9060, &code, None); // after sleep
    run(&mut engine, 9062, 9100, &chrome, None);
    finish(&mut engine, 9101);

    let store = engine.store();
    assert_no_overlap(store, session.id);
    let total: i64 = store
        .activities(session.id)
        .unwrap()
        .iter()
        .map(|a| secs(a.ended_at) - secs(a.started_at))
        .chain(
            store
                .idle_periods(session.id)
                .unwrap()
                .iter()
                .map(|i| secs(i.ended_at) - secs(i.started_at)),
        )
        .sum();
    // 0–760 observed, 760–9000 asleep (not recorded), 9000–9101 observed.
    assert_eq!(total, 760 + 101);
}
