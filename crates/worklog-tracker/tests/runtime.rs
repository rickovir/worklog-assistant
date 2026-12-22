//! Tests of the background tracker thread with fake OS sources.
#![expect(clippy::unwrap_used, reason = "test helpers fail loudly")]

use std::path::PathBuf;
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use chrono::{DateTime, TimeDelta, Utc};
use worklog_core::{
    ActivityStore, ForegroundSource, ForegroundWindow, InputStateSource, ProcessInfo,
    SessionStatus, SourceError, SystemClock, TrackerConfig,
};
use worklog_storage::{OpenMode, SqliteStore, StoreOptions};
use worklog_tracker::{
    Engine, RECOVERY_STALE_AFTER, Tracker, TrackerEvent, TrackerHandle,
    recover_interrupted_sessions,
};

#[derive(Clone)]
struct FakeForeground(Arc<Mutex<Option<ForegroundWindow>>>);

impl ForegroundSource for FakeForeground {
    fn foreground_window(&mut self) -> Result<Option<ForegroundWindow>, SourceError> {
        Ok(self.0.lock().unwrap().clone())
    }
}

/// Input that is always "just now" and never locked.
struct ActiveUser;

impl InputStateSource for ActiveUser {
    fn last_input_at(&mut self, now: DateTime<Utc>) -> Result<DateTime<Utc>, SourceError> {
        Ok(now)
    }
    fn is_session_locked(&mut self) -> Result<bool, SourceError> {
        Ok(false)
    }
}

fn window(name: &str) -> ForegroundWindow {
    ForegroundWindow {
        process: ProcessInfo {
            pid: 1,
            name: Some(name.into()),
            executable_path: Some(PathBuf::from(name)),
        },
        title: Some(format!("{name} window")),
    }
}

fn config() -> TrackerConfig {
    TrackerConfig {
        poll_interval: Duration::from_millis(10),
        ..TrackerConfig::default()
    }
}

fn spawn(
    db: &std::path::Path,
    fg: FakeForeground,
    events: Arc<Mutex<Vec<TrackerEvent>>>,
) -> TrackerHandle {
    let store = SqliteStore::open(db, OpenMode::ReadWriteMigrate, StoreOptions::default()).unwrap();
    Tracker::spawn(
        Engine::new(store, config()),
        config().poll_interval,
        fg,
        ActiveUser,
        SystemClock,
        move |e| {
            events.lock().unwrap().push(e);
        },
    )
}

fn open(db: &std::path::Path) -> SqliteStore {
    SqliteStore::open(db, OpenMode::ReadWriteMigrate, StoreOptions::default()).unwrap()
}

fn wait_until(mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !condition() {
        assert!(Instant::now() < deadline, "condition not met in time");
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn tracker_thread_does_not_start_a_session_by_itself() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("t.db");
    let fg = FakeForeground(Arc::new(Mutex::new(Some(window("Code.exe")))));
    let handle = spawn(&db, fg, Arc::default());
    thread::sleep(Duration::from_millis(100));
    assert!(handle.status().session.is_none());
    assert!(open(&db).recent_sessions(10).unwrap().is_empty());
    handle.shutdown();
    assert!(
        open(&db).recent_sessions(10).unwrap().is_empty(),
        "shutdown must not create a session"
    );
}

#[test]
fn start_poll_switch_and_stop() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("t.db");
    let fg = FakeForeground(Arc::new(Mutex::new(Some(window("Code.exe")))));
    let events = Arc::new(Mutex::new(Vec::new()));
    let handle = spawn(&db, fg.clone(), Arc::clone(&events));

    let session = handle.start().unwrap();
    assert!(handle.start().is_err(), "second start is rejected");
    wait_until(|| handle.status().current.is_some());

    *fg.0.lock().unwrap() = Some(window("chrome.exe"));
    let reader = open(&db);
    wait_until(|| reader.activities(session.id).unwrap().len() == 2);

    let stopped = handle.stop().unwrap();
    assert_eq!(stopped.status, SessionStatus::Stopped);
    assert!(handle.status().session.is_none());
    assert!(handle.stop().is_err(), "stop without a session is rejected");

    let names: Vec<_> = reader
        .activities(session.id)
        .unwrap()
        .into_iter()
        .map(|a| a.details.process_name.unwrap())
        .collect();
    assert_eq!(names, ["Code.exe", "chrome.exe"]);
    assert!(
        events
            .lock()
            .unwrap()
            .iter()
            .any(|e| matches!(e, TrackerEvent::StatusChanged(_)))
    );
}

#[test]
fn shutdown_while_tracking_interrupts_the_session_and_never_resumes() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("t.db");
    let fg = FakeForeground(Arc::new(Mutex::new(Some(window("Code.exe")))));
    let handle = spawn(&db, fg.clone(), Arc::default());
    let session = handle.start().unwrap();
    wait_until(|| handle.status().current.is_some());
    drop(handle); // application exit

    let store = open(&db);
    assert_eq!(
        store.session(session.id).unwrap().status,
        SessionStatus::Interrupted
    );

    // "Restart": a new tracker thread comes up stopped.
    let handle = spawn(&db, fg, Arc::default());
    thread::sleep(Duration::from_millis(50));
    assert!(handle.status().session.is_none());
    assert!(store.active_session().unwrap().is_none());
}

/// On exit the main thread waits in `shutdown` and runs nothing else. A listener that only
/// posts work to it, as the tray's does, must not keep the session from being saved
/// (ADR-0023).
#[test]
fn shutdown_saves_the_session_while_posted_work_is_not_run() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("t.db");
    let store = open(&db);
    let (post, main_thread_queue) = mpsc::channel();
    let handle = Tracker::spawn(
        Engine::new(store, config()),
        config().poll_interval,
        FakeForeground(Arc::new(Mutex::new(Some(window("Code.exe"))))),
        ActiveUser,
        SystemClock,
        move |event| {
            let _ = post.send(event);
        },
    );
    let session = handle.start().unwrap();

    let (done, finished) = mpsc::channel();
    thread::spawn(move || {
        handle.shutdown();
        let _ = done.send(());
    });
    finished
        .recv_timeout(Duration::from_secs(5))
        .expect("shutdown must not wait for the posted work");

    assert_eq!(
        open(&db).session(session.id).unwrap().status,
        SessionStatus::Interrupted
    );
    let last = main_thread_queue.try_iter().last();
    assert!(
        matches!(last, Some(TrackerEvent::StatusChanged(status)) if status.session.is_none()),
        "the last posted status says that tracking ended"
    );
}

#[test]
fn crashed_session_is_recovered_at_startup_and_not_resumed() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("t.db");
    // Simulate a crash: an active session whose heartbeat is two minutes old.
    let crashed_at = Utc::now() - TimeDelta::seconds(120);
    let crashed = open(&db).start_session(crashed_at).unwrap();

    let recovered = recover_interrupted_sessions(&mut open(&db), Utc::now()).unwrap();
    assert_eq!(recovered.len(), 1);
    let stored = open(&db).session(crashed.id).unwrap();
    assert_eq!(stored.status, SessionStatus::Interrupted);
    assert_eq!(stored.ended_at, Some(stored.last_heartbeat_at));
    assert!(open(&db).active_session().unwrap().is_none());
}

#[test]
fn recent_session_of_a_live_instance_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("t.db");
    let live = open(&db).start_session(Utc::now()).unwrap();
    assert!(RECOVERY_STALE_AFTER > Duration::from_secs(30));
    assert!(
        recover_interrupted_sessions(&mut open(&db), Utc::now())
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        open(&db).session(live.id).unwrap().status,
        SessionStatus::Active
    );
}

#[test]
fn start_recovers_a_stale_session_instead_of_failing() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("t.db");
    let stale = open(&db)
        .start_session(Utc::now() - TimeDelta::seconds(600))
        .unwrap();
    let fg = FakeForeground(Arc::new(Mutex::new(Some(window("Code.exe")))));
    let handle = spawn(&db, fg, Arc::default());
    let fresh = handle.start().unwrap();
    assert_ne!(fresh.id, stale.id);
    assert_eq!(
        open(&db).session(stale.id).unwrap().status,
        SessionStatus::Interrupted
    );
    handle.stop().unwrap();
}
