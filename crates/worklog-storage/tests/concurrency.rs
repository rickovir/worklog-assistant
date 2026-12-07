//! Concurrency tests against a real database file, including separate OS processes.
//!
//! The cross-process tests re-launch this test binary with `child_process_entry` as the
//! only test and a role in environment variables, so each child is a genuinely separate
//! process with its own SQLite connection, as the desktop app and MCP server will be.
#![expect(clippy::unwrap_used, reason = "test helpers fail loudly")]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Barrier};
use std::thread;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use worklog_core::{
    ActivityDetails, ActivityStore, NewSegment, OpenSegment, SegmentUpdate, SessionId, StoreError,
    TitleState,
};
use worklog_storage::{OpenMode, SCHEMA_VERSION, SqliteStore, StoreOptions};

const ENV_ROLE: &str = "WORKLOG_TEST_ROLE";
const ENV_DB: &str = "WORKLOG_TEST_DB";
const ENV_SESSION: &str = "WORKLOG_TEST_SESSION";
const ENV_CHILD: &str = "WORKLOG_TEST_CHILD";
const ENV_GO: &str = "WORKLOG_TEST_GO_FILE";
const WRITES_PER_CHILD: usize = 150;

fn now() -> DateTime<Utc> {
    Utc::now()
}

fn open(path: &Path) -> SqliteStore {
    SqliteStore::open(path, OpenMode::ReadWriteMigrate, StoreOptions::default()).unwrap()
}

fn spawn_child(role: &str, db: &Path, go: &Path, extra: &[(&str, String)]) -> Child {
    let mut cmd = Command::new(std::env::current_exe().unwrap());
    cmd.args([
        "child_process_entry",
        "--exact",
        "--nocapture",
        "--test-threads=1",
    ])
    .env(ENV_ROLE, role)
    .env(ENV_DB, db)
    .env(ENV_GO, go)
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    for (key, value) in extra {
        cmd.env(key, value);
    }
    cmd.spawn().unwrap()
}

fn wait_for_go(go: &Path) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !go.exists() {
        assert!(
            Instant::now() < deadline,
            "parent never released the barrier"
        );
        thread::sleep(Duration::from_millis(5));
    }
}

/// Entry point for child processes. Does nothing when run as a normal test.
#[test]
fn child_process_entry() {
    let Ok(role) = std::env::var(ENV_ROLE) else {
        return;
    };
    let db = PathBuf::from(std::env::var(ENV_DB).unwrap());
    let go = PathBuf::from(std::env::var(ENV_GO).unwrap());
    let mut store = open(&db);
    wait_for_go(&go);
    match role.as_str() {
        "writer" => {
            let session = SessionId(std::env::var(ENV_SESSION).unwrap().parse().unwrap());
            let child = std::env::var(ENV_CHILD).unwrap();
            for i in 0..WRITES_PER_CHILD {
                let at = now();
                let opened = store
                    .apply_update(&SegmentUpdate {
                        session_id: session,
                        heartbeat_at: at,
                        extend: None,
                        discard: None,
                        open: Some((
                            NewSegment::Activity(ActivityDetails {
                                pid: Some(1),
                                process_name: Some(format!("child-{child}")),
                                executable_path: None,
                                window_title: Some(format!("write {i}")),
                                title_state: TitleState::Full,
                            }),
                            at,
                        )),
                    })
                    .unwrap()
                    .unwrap();
                let OpenSegment::Activity(_) = opened else {
                    panic!("expected activity")
                };
            }
            println!("RESULT:done");
        }
        "starter" => match store.start_session(now()) {
            Ok(_) => println!("RESULT:started"),
            Err(StoreError::ActiveSessionExists) => println!("RESULT:conflict"),
            Err(other) => println!("RESULT:error {other}"),
        },
        other => panic!("unknown role {other}"),
    }
}

fn result_line(child: Child) -> String {
    let output = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "child failed:\n{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    stdout
        .lines()
        .find_map(|line| {
            line.split_once("RESULT:")
                .map(|(_, result)| result.trim().to_owned())
        })
        .unwrap_or_else(|| panic!("child printed no result:\n{stdout}"))
}

#[test]
fn concurrent_first_open_migrates_exactly_once() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("race.db");
    let barrier = Arc::new(Barrier::new(8));
    let handles: Vec<_> = (0..8)
        .map(|_| {
            let (db, barrier) = (db.clone(), Arc::clone(&barrier));
            thread::spawn(move || {
                barrier.wait();
                SqliteStore::open(&db, OpenMode::ReadWriteMigrate, StoreOptions::default())
                    .map(|_| ())
            })
        })
        .collect();
    for handle in handles {
        handle.join().unwrap().unwrap();
    }
    let reader = SqliteStore::open(&db, OpenMode::ReadOnly, StoreOptions::default()).unwrap();
    assert!(reader.recent_sessions(1).unwrap().is_empty());
}

#[test]
fn read_only_open_refuses_an_unmigrated_database() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("empty.db");
    rusqlite_free_create(&db);
    let err = SqliteStore::open(&db, OpenMode::ReadOnly, StoreOptions::default()).unwrap_err();
    assert!(
        matches!(err, StoreError::SchemaVersion { found: 0, expected } if expected == SCHEMA_VERSION)
    );
}

/// Creates an empty file; SQLite treats a zero-byte file as an empty database.
fn rusqlite_free_create(path: &Path) {
    std::fs::write(path, b"").unwrap();
}

#[test]
fn separate_processes_write_concurrently_without_losing_rows() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("shared.db");
    let go = dir.path().join("go");
    let mut parent = open(&db);
    let session = parent.start_session(now()).unwrap();

    let children: Vec<Child> = (0..3)
        .map(|n| {
            spawn_child(
                "writer",
                &db,
                &go,
                &[
                    (ENV_SESSION, session.id.0.to_string()),
                    (ENV_CHILD, n.to_string()),
                ],
            )
        })
        .collect();

    // Readers in this process keep querying while the children write.
    let reader = SqliteStore::open(&db, OpenMode::ReadOnly, StoreOptions::default()).unwrap();
    std::fs::write(&go, b"go").unwrap();
    let mut reads = 0;
    let started = Instant::now();
    while started.elapsed() < Duration::from_millis(300) {
        reader.activities(session.id).unwrap();
        reads += 1;
    }
    for child in children {
        assert_eq!(result_line(child), "done");
    }

    let activities = reader.activities(session.id).unwrap();
    assert_eq!(activities.len(), 3 * WRITES_PER_CHILD);
    for n in 0..3 {
        let name = format!("child-{n}");
        let count = activities
            .iter()
            .filter(|a| a.details.process_name.as_deref() == Some(&name))
            .count();
        assert_eq!(count, WRITES_PER_CHILD, "{name}");
    }
    assert!(reads > 0, "reader made progress during writes");
}

#[test]
fn separate_processes_racing_to_start_get_exactly_one_session() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("start.db");
    let go = dir.path().join("go");
    drop(open(&db));

    let children: Vec<Child> = (0..4)
        .map(|_| spawn_child("starter", &db, &go, &[]))
        .collect();
    std::fs::write(&go, b"go").unwrap();
    let mut results: Vec<String> = children.into_iter().map(result_line).collect();
    results.sort();
    assert_eq!(results, ["conflict", "conflict", "conflict", "started"]);
    assert!(open(&db).active_session().unwrap().is_some());
}
