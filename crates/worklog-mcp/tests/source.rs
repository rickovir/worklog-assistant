//! The database is only read (proposal §2, §9): nothing changes after every tool, the
//! server's connection refuses writes, a missing file is never created, and an unknown
//! schema version asks for an update.
#![expect(clippy::unwrap_used, reason = "tests")]

mod common;

use rusqlite::{Connection, OpenFlags, types::ValueRef};
use worklog_exporter::{Contents, DateRange};
use worklog_mcp::{
    DatabaseState, Detail, Exposure, GroupBy, Source, SourceError, expose, get_day, get_entries,
    list_days,
};

use common::{Db, TZ, date, empty_db, options, seeded_db, utc};

fn all_flags() -> Exposure {
    Exposure {
        window_titles: true,
        notes: true,
        development_activity: true,
    }
}

/// Every row of every table, as text, plus the schema version.
fn checksum(conn: &Connection) -> Vec<String> {
    let tables: Vec<String> = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let mut out = vec![format!(
        "user_version={}",
        conn.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
            .unwrap()
    )];
    for table in tables {
        let mut stmt = conn.prepare(&format!("SELECT * FROM \"{table}\"")).unwrap();
        let columns = stmt.column_count();
        let mut rows = stmt.query([]).unwrap();
        while let Some(row) = rows.next().unwrap() {
            let mut line = format!("{table}:");
            for i in 0..columns {
                let value = match row.get_ref(i).unwrap() {
                    ValueRef::Null => "null".to_owned(),
                    ValueRef::Integer(n) => n.to_string(),
                    ValueRef::Real(f) => f.to_string(),
                    ValueRef::Text(t) => String::from_utf8_lossy(t).into_owned(),
                    ValueRef::Blob(b) => format!("{b:?}"),
                };
                line.push_str(&value);
                line.push('|');
            }
            out.push(line);
        }
    }
    out
}

fn data_version(conn: &Connection) -> i64 {
    conn.query_row("PRAGMA data_version", [], |r| r.get(0))
        .unwrap()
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

fn set_user_version(db: &Db, version: i64) {
    let conn = Connection::open(&db.path).unwrap();
    conn.pragma_update(None, "user_version", version).unwrap();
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
