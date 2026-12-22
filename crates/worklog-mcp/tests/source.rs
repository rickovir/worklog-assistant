//! The database is only read (proposal §2, §9): nothing changes after every tool, the
//! server's connection refuses writes, a missing file is never created, and an unknown
//! schema version asks for an update.
#![expect(clippy::unwrap_used, reason = "tests")]

mod common;

use rusqlite::{Connection, OpenFlags};
use worklog_exporter::{Contents, DateRange};
use worklog_mcp::{
    DatabaseState, Detail, Exposure, GroupBy, Source, SourceError, expose, get_day, get_entries,
    list_days,
};

use common::{
    Db, TZ, checksum, data_version, date, empty_db, options, seeded_db, set_user_version, utc,
};

fn all_flags() -> Exposure {
    Exposure {
        window_titles: true,
        notes: true,
        development_activity: true,
    }
}

/// Calls every tool's read for the seeded dates, with every flag on.
fn call_every_tool(db: &Db) {
    let source = Source::new(db.path.clone(), all_flags());
    assert_eq!(source.probe(), DatabaseState::Ready);
    let range = DateRange::new(date("2026-12-07"), date("2026-12-10")).unwrap();
    let doc = expose(source.read(range, &TZ, &options()).unwrap(), all_flags());
    let _ = list_days(&doc);
    let _ = get_entries(&doc, GroupBy::DayProject);
    for day in range.dates() {
        get_day(&doc, day, Detail::Summary, None).unwrap();
        get_day(&doc, day, Detail::Timeline, None).unwrap();
    }
}

#[test]
fn every_tool_leaves_the_database_exactly_as_it_was() {
    let db = seeded_db();
    let observer = Connection::open_with_flags(&db.path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let before = checksum(&observer);
    let version = data_version(&observer);
    assert!(before.len() > 20, "the fixture has rows");
    for _ in 0..3 {
        call_every_tool(&db);
    }
    assert_eq!(
        data_version(&observer),
        version,
        "no other connection committed"
    );
    assert_eq!(checksum(&observer), before);
}

#[test]
fn the_servers_connection_refuses_writes() {
    let db = seeded_db();
    let source = Source::new(db.path.clone(), Exposure::default());
    let mut store = source.open().unwrap();
    assert!(
        store
            .create_project("Written by MCP", utc("2026-12-11T00:00:00Z"))
            .is_err()
    );
    assert!(
        worklog_core::ActivityStore::start_session(&mut store, utc("2026-12-11T00:00:00Z"))
            .is_err()
    );
    assert!(
        store
            .set_title_mode(worklog_core::TitleCaptureMode::Full)
            .is_err()
    );
    drop(store);
    let check = Connection::open_with_flags(&db.path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let written: i64 = check
        .query_row(
            "SELECT count(*) FROM projects WHERE name = 'Written by MCP'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(written, 0);
}

#[test]
fn a_missing_database_is_reported_and_never_created() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("worklog.db");
    let source = Source::new(path.clone(), Exposure::default());
    assert_eq!(source.probe(), DatabaseState::Missing);
    let range = DateRange::single(date("2026-12-07"));
    let err = source.read(range, &TZ, &options()).unwrap_err();
    assert!(matches!(err, SourceError::Missing { .. }), "{err:?}");
    let message = err.to_string();
    assert!(
        message.contains("No Worklog Assistant database found"),
        "{message}"
    );
    assert!(message.contains("start the app once"), "{message}");
    assert!(!path.exists());
    assert_eq!(
        std::fs::read_dir(dir.path()).unwrap().count(),
        0,
        "no -wal or -shm either"
    );
}

#[test]
fn a_newer_schema_asks_to_update_the_server() {
    let db = empty_db();
    let expected = Source::expected_schema_version();
    set_user_version(&db, expected + 1);
    let source = Source::new(db.path.clone(), Exposure::default());
    assert_eq!(
        source.probe(),
        DatabaseState::ServerOutdated {
            found: expected + 1
        }
    );
    let err = source
        .read(DateRange::single(date("2026-12-07")), &TZ, &options())
        .unwrap_err();
    assert!(matches!(err, SourceError::ServerOutdated { .. }), "{err:?}");
    assert!(
        err.to_string()
            .starts_with("Worklog Assistant was updated; update worklog-mcp to the same version"),
        "{err}"
    );
}

#[test]
fn an_older_schema_asks_to_start_the_updated_app() {
    let db = empty_db();
    let expected = Source::expected_schema_version();
    set_user_version(&db, expected - 1);
    let source = Source::new(db.path.clone(), Exposure::default());
    assert_eq!(
        source.probe(),
        DatabaseState::DatabaseOutdated {
            found: expected - 1
        }
    );
    let err = source
        .read(DateRange::single(date("2026-12-07")), &TZ, &options())
        .unwrap_err();
    assert!(
        err.to_string().contains("start the updated app once"),
        "{err}"
    );
    // Nothing was migrated by the reader.
    let conn = Connection::open_with_flags(&db.path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(version, expected - 1);
}

#[test]
fn development_activity_is_read_only_with_the_flag() {
    let db = seeded_db();
    let off = Source::new(db.path.clone(), Exposure::default());
    let on = Source::new(db.path.clone(), all_flags());
    assert_eq!(off.contents(), Contents::Entries);
    assert_eq!(on.contents(), Contents::EntriesAndActivity);
    let range = DateRange::single(date("2026-12-07"));
    let without = off.read(range, &TZ, &options()).unwrap();
    assert_eq!(without.schema_version, "1.1");
    assert!(without.repositories.is_none());
    assert!(without.days.iter().all(|d| d.activity.is_none()));
    let with = on.read(range, &TZ, &options()).unwrap();
    assert_eq!(with.schema_version, "1.2");
    assert_eq!(with.days[0].activity.as_ref().unwrap().len(), 4);
}

// ----- the app's files stay as they are (ADR-0021, "Claude Desktop's container") ----------

/// Name and content of every file in the folder, except the `-shm` index: SQLite keeps
/// its locks there and rebuilds it from the WAL.
fn files(dir: &std::path::Path) -> std::collections::BTreeMap<String, Vec<u8>> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|file| file.unwrap())
        .map(|file| (file.file_name().into_string().unwrap(), file.path()))
        .filter(|(name, _)| !name.ends_with("-shm"))
        .map(|(name, path)| (name, std::fs::read(path).unwrap()))
        .collect()
}

fn sessions(source: &Source) -> Result<usize, SourceError> {
    let range = DateRange::new(date("2026-12-01"), date("2026-12-31")).unwrap();
    source
        .read(range, &TZ, &options())
        .map(|document| document.sessions.len())
}

fn add_session(conn: &Connection, start: &str) {
    let start = utc(start).timestamp_millis();
    conn.execute(
        "INSERT INTO tracking_sessions (started_at, ended_at, last_heartbeat_at, status)
         VALUES (?1, ?2, ?2, 'stopped')",
        [start, start + 60_000],
    )
    .unwrap();
}

#[test]
fn a_private_copy_of_a_package_is_refused_and_left_alone() {
    let db = empty_db();
    let private = db.dir.path().join(r"Packages/Claude_x/LocalCache/Roaming");
    std::fs::create_dir_all(&private).unwrap();
    let path = private.join("worklog.db");
    std::fs::copy(&db.path, &path).unwrap();
    let before = files(&private);
    let source = Source::new(path, Exposure::default());
    assert_eq!(source.probe(), DatabaseState::Redirected);
    let err = sessions(&source).unwrap_err();
    assert!(matches!(err, SourceError::Redirected), "{err:?}");
    assert!(err.to_string().contains("normal terminal window"), "{err}");
    assert_eq!(files(&private), before);
}

#[test]
fn with_the_app_closed_no_file_is_created() {
    let db = empty_db();
    // Characters with a meaning in an SQLite URI.
    let folder = db.dir.path().join("a folder #1 100%20");
    std::fs::create_dir(&folder).unwrap();
    let path = folder.join("worklog.db");
    std::fs::copy(&db.path, &path).unwrap();
    let before = files(&folder);
    let source = Source::new(path, Exposure::default());
    assert_eq!(source.probe(), DatabaseState::Ready);
    assert_eq!(sessions(&source).unwrap(), 0);
    assert_eq!(files(&folder), before);
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1, "no -shm");
}

/// The last connection to close normally checkpoints the WAL into the main file and deletes
/// it. If that main file is a private copy, the app's rows are lost.
#[test]
fn a_wal_is_read_but_never_checkpointed_or_deleted() {
    let db = empty_db();
    let app = Connection::open(&db.path).unwrap();
    add_session(&app, "2026-12-07T02:00:00Z");
    // The files as the app leaves them when it is killed: nobody has them open.
    let left = tempfile::tempdir().unwrap();
    for suffix in ["", "-wal", "-shm"] {
        let name = format!("worklog.db{suffix}");
        std::fs::copy(db.dir.path().join(&name), left.path().join(&name)).unwrap();
    }
    let before = files(left.path());
    assert!(!before["worklog.db-wal"].is_empty());
    let source = Source::new(left.path().join("worklog.db"), Exposure::default());
    assert_eq!(sessions(&source).unwrap(), 1, "the row is only in the WAL");
    assert_eq!(files(left.path()), before);
}

#[test]
fn the_app_loses_nothing_when_it_closes_after_a_read() {
    let db = empty_db();
    let source = Source::new(db.path.clone(), Exposure::default());
    let app = Connection::open(&db.path).unwrap();
    add_session(&app, "2026-12-07T02:00:00Z");
    assert_eq!(sessions(&source).unwrap(), 1);
    add_session(&app, "2026-12-07T03:00:00Z");
    assert_eq!(sessions(&source).unwrap(), 2);
    app.close().unwrap();
    assert_eq!(files(db.dir.path()).len(), 1, "the app removed its WAL");
    assert_eq!(sessions(&source).unwrap(), 2);
}

#[test]
fn a_wal_without_its_index_is_busy_and_nothing_is_created() {
    let db = empty_db();
    std::fs::write(db.dir.path().join("worklog.db-wal"), b"").unwrap();
    let source = Source::new(db.path.clone(), Exposure::default());
    assert_eq!(source.probe(), DatabaseState::Busy);
    assert_eq!(std::fs::read_dir(db.dir.path()).unwrap().count(), 2);
}
