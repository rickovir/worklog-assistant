//! Migration safety (ADR-0010, ADR-0011): verified backup, atomic upgrade, no re-application, and
//! a realistic schema v1 database whose tracking data must survive unchanged.

use std::path::{Path, PathBuf};

use rusqlite::types::Value;
use rusqlite::{Connection, OpenFlags};
use worklog_core::StoreError;

use crate::connection::{self, OpenMode, StoreOptions};
use crate::migrations::{MIGRATIONS, SCHEMA_VERSION, V1_TABLES, migrate, migrate_with};
use crate::store::SqliteStore;

/// Evidence tables (migrations 0002 and 0003).
const EVIDENCE_TABLES: &[&str] = &[
    "evidence_sources",
    "remote_repositories",
    "local_clones",
    "clone_remotes",
    "projects",
    "project_repositories",
    "evidence_items",
    "evidence_revisions",
    "sync_runs",
    "sync_cursors",
    "evidence_state",
    "clone_sightings",
    "evidence_project_overrides",
    "evidence_observations",
    "revision_observations",
];

const DAY: i64 = 1_796_688_000_000; // 2026-12-08T00:00:00Z
const MIN: i64 = 60_000;

/// A schema v1 database as Phase 1–3 builds leave it: finished, interrupted and active
/// sessions; activities in every title state (including Unicode, NULL process data and
/// zero-length segments); both idle reasons; enabled and disabled privacy rules; and
/// settings.
fn create_v1_database(path: &Path) {
    let options = StoreOptions::default();
    let mut conn = connection::open(path, OpenMode::ReadWriteMigrate, options).unwrap();
    assert_eq!(
        migrate_with(&mut conn, options, &MIGRATIONS[..1]).unwrap(),
        [1]
    );
    let t = |minutes: i64| DAY + minutes * MIN;
    conn.execute_batch(&format!(
        "
        INSERT INTO tracking_sessions (id, started_at, ended_at, last_heartbeat_at, status) VALUES
            (1, {s1}, {e1}, {e1}, 'stopped'),
            (2, {s2}, {e2}, {h2}, 'interrupted'),
            (3, {s3}, NULL, {h3}, 'active');
        INSERT INTO activities (id, session_id, started_at, ended_at, pid, process_name,
                                executable_path, window_title, title_state) VALUES
            (1, 1, {a1}, {a2}, 4120, 'Code.exe', 'C:\\Program Files\\Microsoft VS Code\\Code.exe',
                'export.rs — worklog-assistant — Visual Studio Code', 'full'),
            (2, 1, {a2}, {a3}, 9812, 'chrome.exe', 'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe',
                NULL, 'redacted'),
            (3, 1, {a3}, {a4}, NULL, NULL, NULL, NULL, 'excluded'),
            (4, 1, {a4}, {a4}, 77, 'explorer.exe', 'C:\\Windows\\explorer.exe', NULL, 'unavailable'),
            (5, 2, {s2}, {e2}, 4120, 'Code.exe', 'C:\\Program Files\\Microsoft VS Code\\Code.exe',
                'Überprüfung 日本語 ✓ — notes.md', 'full'),
            (6, 3, {s3}, {h3}, 501, 'WindowsTerminal.exe', NULL, 'cargo test', 'full');
        INSERT INTO idle_periods (id, session_id, started_at, ended_at, reason) VALUES
            (1, 1, {i1}, {i2}, 'inactivity'),
            (2, 1, {i3}, {i4}, 'locked'),
            (3, 2, {e2}, {e2}, 'inactivity');
        INSERT INTO privacy_rules (id, match_kind, pattern, action, enabled, created_at) VALUES
            (1, 'process_name', 'KeePassXC.exe', 'exclude', 1, {s1}),
            (2, 'title_contains', 'Private Browsing', 'redact_title', 1, {s1}),
            (3, 'executable_path', 'C:\\Tools\\secret\\*', 'exclude', 0, {s2});
        INSERT INTO settings (key, value) VALUES ('title_mode', 'full');
        ",
        s1 = t(9 * 60),
        e1 = t(12 * 60),
        s2 = t(13 * 60),
        e2 = t(14 * 60),
        h2 = t(14 * 60),
        s3 = t(15 * 60),
        h3 = t(15 * 60 + 30),
        a1 = t(9 * 60),
        a2 = t(10 * 60),
        a3 = t(11 * 60),
        a4 = t(12 * 60),
        i1 = t(10 * 60 + 15),
        i2 = t(10 * 60 + 25),
        i3 = t(11 * 60 + 40),
        i4 = t(11 * 60 + 50),
    ))
    .unwrap();
    assert_eq!(version(&conn), 1);
}

fn version(conn: &Connection) -> i64 {
    conn.query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap()
}

fn raw(path: &Path) -> Connection {
    Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap()
}

fn rows(conn: &Connection, table: &str) -> Vec<Vec<Value>> {
    let mut stmt = conn
        .prepare(&format!("SELECT * FROM {table} ORDER BY 1"))
        .unwrap();
    let columns = stmt.column_count();
    stmt.query_map([], |row| {
        (0..columns).map(|i| row.get::<_, Value>(i)).collect()
    })
    .unwrap()
    .collect::<Result<_, _>>()
    .unwrap()
}

/// Every row of every v1 table plus the SQL of every v1 table and index.
#[derive(Debug, PartialEq)]
struct V1Snapshot {
    rows: Vec<(String, Vec<Vec<Value>>)>,
    schema: Vec<(String, String, Option<String>)>,
}

fn v1_snapshot(conn: &Connection) -> V1Snapshot {
    let rows = V1_TABLES
        .iter()
        .map(|table| ((*table).to_owned(), rows(conn, table)))
        .collect();
    let list = V1_TABLES
        .iter()
        .map(|t| format!("'{t}'"))
        .collect::<Vec<_>>()
        .join(", ");
    let mut stmt = conn
        .prepare(&format!(
            "SELECT type, name, sql FROM sqlite_master WHERE tbl_name IN ({list}) ORDER BY name"
        ))
        .unwrap();
    let schema = stmt
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    V1Snapshot { rows, schema }
}

fn full_schema(conn: &Connection) -> Vec<(String, String, Option<String>)> {
    let mut stmt = conn
        .prepare("SELECT type, name, sql FROM sqlite_master ORDER BY type, name")
        .unwrap();
    stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn table_exists(conn: &Connection, table: &str) -> bool {
    conn.query_row(
        "SELECT count(*) > 0 FROM sqlite_master WHERE type = 'table' AND name = ?1",
        [table],
        |row| row.get(0),
    )
    .unwrap()
}

fn open(path: &Path) -> Result<SqliteStore, StoreError> {
    SqliteStore::open(path, OpenMode::ReadWriteMigrate, StoreOptions::default())
}

fn backup_path(db: &Path, suffix: &str) -> PathBuf {
    db.with_file_name(format!("worklog.db.pre-v{SCHEMA_VERSION}{suffix}.bak"))
}

fn files_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn schema_version_is_ten() {
    assert_eq!(SCHEMA_VERSION, 10);
    assert_eq!(MIGRATIONS.len(), 10);
}

#[test]
fn realistic_v1_database_migrates_with_tracking_data_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("worklog.db");
    create_v1_database(&db);
    let before = v1_snapshot(&raw(&db));
    assert_eq!(before.rows[0].1.len(), 3, "sessions");
    assert_eq!(before.rows[1].1.len(), 6, "activities");
    assert_eq!(before.rows[2].1.len(), 3, "idle periods");
    assert_eq!(before.rows[3].1.len(), 3, "privacy rules");
    assert_eq!(before.rows[4].1.len(), 1, "settings");

    let store = open(&db).unwrap();
    assert_eq!(
        store.pre_migration_backup(),
        Some(backup_path(&db, "").as_path())
    );
    let after = v1_snapshot(&store.conn);
    assert_eq!(after, before, "v1 rows and v1 schema are unchanged");
    assert_eq!(version(&store.conn), SCHEMA_VERSION);
    for table in EVIDENCE_TABLES {
        assert!(table_exists(&store.conn, table), "{table} created");
    }
    // Foreign keys hold across the whole file.
    let violations: i64 = store
        .conn
        .query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(violations, 0);
    // The tracking API still reads the migrated data.
    let active = store.active_session().unwrap().unwrap();
    assert_eq!(active.id.0, 3);
    assert_eq!(store.recent_sessions(10).unwrap().len(), 3);
}

#[test]
fn backup_is_verified_and_opens_independently() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("worklog.db");
    create_v1_database(&db);
    let before = v1_snapshot(&raw(&db));
    drop(open(&db).unwrap());

    // Move the backup somewhere else entirely: it must stand alone.
    let elsewhere = tempfile::tempdir().unwrap();
    let copy = elsewhere.path().join("restored.db");
    std::fs::copy(backup_path(&db, ""), &copy).unwrap();
    let conn = raw(&copy);
    let integrity: String = conn
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .unwrap();
    assert_eq!(integrity, "ok");
    let mode: String = conn
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .unwrap();
    assert_eq!(mode, "delete", "a standalone file, no WAL sidecars needed");
    assert_eq!(version(&conn), 1);
    assert_eq!(v1_snapshot(&conn), before);
    for table in EVIDENCE_TABLES {
        assert!(
            !table_exists(&conn, table),
            "{table} absent from the backup"
        );
    }
    // No sidecar files were left next to the backup.
    let names = files_in(dir.path());
    assert!(
        names
            .iter()
            .all(|n| !n.starts_with(&format!("worklog.db.pre-v{SCHEMA_VERSION}.bak-"))),
        "{names:?}"
    );
}

#[test]
fn restoring_the_backup_returns_the_v1_database_and_upgrades_again() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("worklog.db");
    create_v1_database(&db);
    let before = v1_snapshot(&raw(&db));
    {
        let mut store = open(&db).unwrap();
        store.create_project("Worklog", chrono::Utc::now()).unwrap();
    }
    // Restore: with the app closed, the WAL has been checkpointed and removed.
    assert!(!db.with_file_name("worklog.db-wal").exists());
    std::fs::copy(backup_path(&db, ""), &db).unwrap();
    {
        let conn = raw(&db);
        assert_eq!(version(&conn), 1);
        assert_eq!(v1_snapshot(&conn), before);
        assert!(!table_exists(&conn, "projects"));
    }

    let store = open(&db).unwrap();
    // The first backup is kept; the second upgrade writes a new one.
    assert_eq!(
        store.pre_migration_backup(),
        Some(backup_path(&db, "-2").as_path())
    );
    assert!(backup_path(&db, "").exists());
    assert_eq!(v1_snapshot(&store.conn), before);
    let projects: i64 = store
        .conn
        .query_row("SELECT count(*) FROM projects", [], |row| row.get(0))
        .unwrap();
    assert_eq!(projects, 0);
}

#[test]
fn a_failing_migration_leaves_the_v1_database_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("worklog.db");
    create_v1_database(&db);
    // A stray table with a name migration 0002 needs. 0002 creates several tables
    // before it reaches this one, so those must be rolled back too.
    raw_rw(&db)
        .execute_batch("CREATE TABLE sync_runs (stray INTEGER)")
        .unwrap();
    let before = v1_snapshot(&raw(&db));
    let schema_before = full_schema(&raw(&db));

    let err = open(&db).unwrap_err();
    assert!(matches!(err, StoreError::Backend(_)), "{err:?}");

    let conn = raw(&db);
    assert_eq!(version(&conn), 1, "version unchanged");
    assert_eq!(full_schema(&conn), schema_before, "no 0002 object survived");
    assert!(!table_exists(&conn, "evidence_sources"));
    assert_eq!(v1_snapshot(&conn), before, "tracking data intact");
    // The verified backup taken before the attempt is still there.
    assert_eq!(version(&raw(&backup_path(&db, ""))), 1);
}

#[test]
fn a_failure_in_the_last_statement_rolls_back_every_earlier_one() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("worklog.db");
    create_v1_database(&db);
    let before = v1_snapshot(&raw(&db));
    let schema_before = full_schema(&raw(&db));

    let failing = format!(
        "{}\nCREATE TABLE settings (duplicate INTEGER);",
        MIGRATIONS[1]
    );
    let options = StoreOptions::default();
    let mut conn = connection::open(&db, OpenMode::ReadWriteMigrate, options).unwrap();
    assert!(migrate_with(&mut conn, options, &[MIGRATIONS[0], &failing]).is_err());
    drop(conn);

    let conn = raw(&db);
    assert_eq!(version(&conn), 1);
    assert_eq!(full_schema(&conn), schema_before);
    assert_eq!(v1_snapshot(&conn), before);
}

#[test]
fn an_already_migrated_database_is_not_migrated_or_backed_up_again() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("worklog.db");
    create_v1_database(&db);
    {
        let mut store = open(&db).unwrap();
        store.create_project("Worklog", chrono::Utc::now()).unwrap();
    }
    let files_before = files_in(dir.path());
    let schema_before = full_schema(&raw(&db));

    let store = open(&db).unwrap();
    assert_eq!(store.pre_migration_backup(), None);
    drop(store);
    assert_eq!(files_in(dir.path()), files_before, "no new backup");
    assert_eq!(full_schema(&raw(&db)), schema_before);

    let options = StoreOptions::default();
    let mut conn = connection::open(&db, OpenMode::ReadWriteMigrate, options).unwrap();
    assert_eq!(migrate(&mut conn, options).unwrap(), Vec::<i64>::new());
    let projects: i64 = conn
        .query_row("SELECT count(*) FROM projects", [], |row| row.get(0))
        .unwrap();
    assert_eq!(projects, 1, "data written after the upgrade is kept");
}

#[test]
fn a_new_database_needs_no_backup() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("worklog.db");
    let store = open(&db).unwrap();
    assert_eq!(store.pre_migration_backup(), None);
    assert_eq!(version(&store.conn), SCHEMA_VERSION);
    drop(store);
    assert!(files_in(dir.path()).iter().all(|n| !n.ends_with(".bak")));
}

#[test]
fn a_newer_schema_is_refused_without_a_backup() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("worklog.db");
    drop(open(&db).unwrap());
    let newer = SCHEMA_VERSION + 1;
    raw_rw(&db)
        .pragma_update(None, "user_version", newer)
        .unwrap();
    let err = open(&db).unwrap_err();
    assert!(
        matches!(
            err,
            StoreError::SchemaVersion {
                found,
                expected: SCHEMA_VERSION
            } if found == newer
        ),
        "{err:?}"
    );
    assert!(files_in(dir.path()).iter().all(|n| !n.ends_with(".bak")));
}

#[test]
fn a_read_only_open_never_migrates() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("worklog.db");
    create_v1_database(&db);
    let err = SqliteStore::open(&db, OpenMode::ReadOnly, StoreOptions::default()).unwrap_err();
    assert!(matches!(
        err,
        StoreError::SchemaVersion {
            found: 1,
            expected: SCHEMA_VERSION
        }
    ));
    assert_eq!(version(&raw(&db)), 1);
    assert!(files_in(dir.path()).iter().all(|n| !n.ends_with(".bak")));
}

#[test]
fn existing_backups_are_never_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("worklog.db");
    create_v1_database(&db);
    std::fs::write(backup_path(&db, ""), b"an older backup").unwrap();
    let store = open(&db).unwrap();
    assert_eq!(
        store.pre_migration_backup(),
        Some(backup_path(&db, "-2").as_path())
    );
    assert_eq!(
        std::fs::read(backup_path(&db, "")).unwrap(),
        b"an older backup"
    );
}

fn raw_rw(path: &Path) -> Connection {
    Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE).unwrap()
}

// ------------------------------------------------------------ backup fault injection

/// Opens a realistic v1 database with `fault` applied to the backup between writing and
/// verifying it, and checks that nothing was migrated and the file is byte-identical.
fn assert_fault_blocks_migration(fault: &dyn Fn(&Path)) {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("worklog.db");
    create_v1_database(&db);
    let bytes_before = std::fs::read(&db).unwrap();
    let names_before = files_in(dir.path());

    let err = SqliteStore::open_with_backup_fault(
        &db,
        OpenMode::ReadWriteMigrate,
        StoreOptions::default(),
        fault,
    )
    .unwrap_err();
    let StoreError::Backend(source) = &err else {
        panic!("{err:?}");
    };
    assert!(source.is::<crate::BackupError>(), "{err:?}");

    assert_eq!(
        std::fs::read(&db).unwrap(),
        bytes_before,
        "database file unchanged"
    );
    assert_eq!(
        files_in(dir.path()),
        names_before,
        "the rejected backup and its side files are removed"
    );
    let conn = raw(&db);
    assert_eq!(version(&conn), 1, "migration never started");
    for table in EVIDENCE_TABLES {
        assert!(!table_exists(&conn, table), "{table}");
    }
    let mut fresh = tempfile::tempdir().unwrap().keep();
    fresh.push("expected.db");
    create_v1_database(&fresh);
    assert_eq!(v1_snapshot(&conn), v1_snapshot(&raw(&fresh)));
}

#[test]
fn a_backup_missing_a_row_blocks_the_migration() {
    assert_fault_blocks_migration(&|backup| {
        raw_rw(backup)
            .execute("DELETE FROM activities WHERE id = 6", [])
            .unwrap();
    });
}

#[test]
fn a_backup_with_a_changed_row_blocks_the_migration() {
    assert_fault_blocks_migration(&|backup| {
        raw_rw(backup)
            .execute(
                "UPDATE privacy_rules SET enabled = 1 - enabled WHERE id = 3",
                [],
            )
            .unwrap();
    });
}

#[test]
fn a_backup_with_another_schema_version_blocks_the_migration() {
    assert_fault_blocks_migration(&|backup| {
        raw_rw(backup)
            .pragma_update(None, "user_version", 9)
            .unwrap();
    });
}

#[test]
fn a_corrupt_backup_blocks_the_migration() {
    assert_fault_blocks_migration(&|backup| {
        let mut bytes = std::fs::read(backup).unwrap();
        let page = 4096;
        assert!(bytes.len() >= 3 * page, "the copy spans several pages");
        bytes[2 * page..3 * page].fill(0xA5);
        std::fs::write(backup, bytes).unwrap();
    });
}

#[test]
fn a_missing_backup_blocks_the_migration() {
    assert_fault_blocks_migration(&|backup| std::fs::remove_file(backup).unwrap());
}

// ------------------------------------------------------- 0003: evidence provenance

#[test]
fn a_v2_evidence_database_upgrades_with_provenance_from_its_recorders() {
    use worklog_evidence::RemoteRepositoryKey;

    use crate::evidence::EvidenceSourceId;
    use crate::evidence_tests::pull_request;

    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("worklog.db");
    create_v1_database(&db);
    let first = pull_request(1001, "Fix overflow");
    let second = pull_request(1001, "Fix overflow in export");
    let repo = RemoteRepositoryKey::from_remote_url("https://github.com/upstream/app").unwrap();
    {
        let options = StoreOptions::default();
        let mut conn = connection::open(&db, OpenMode::ReadWriteMigrate, options).unwrap();
        assert_eq!(
            migrate_with(&mut conn, options, &MIGRATIONS[..2]).unwrap(),
            [2]
        );
        conn.execute_batch(
            "INSERT INTO evidence_sources (id, provider, instance, account_user_id,
                 account_login, credential_name, created_at) VALUES
                 (1, 'github', 'github.com', 42, 'me', 'WorklogAssistant/github/github.com', 0),
                 (2, 'github', 'github.com', 43, 'me-work', 'WorklogAssistant/github/github.com-2', 0);
             INSERT INTO evidence_items (id, uid, kind, provider, external_id, first_recorded_at)
                 VALUES (1, 'github:pull_request:1001', 'pull_request', 'github', '1001', 100);
             INSERT INTO sync_runs (id, source_id, started_at, ended_at, status) VALUES
                 (1, 1, 0, 10, 'ok'), (2, 2, 0, 10, 'ok');",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO remote_repositories (id, host, port, path, created_at, updated_at)
             VALUES (1, ?1, ?2, ?3, 0, 0)",
            rusqlite::params![repo.host(), repo.port(), repo.path()],
        )
        .unwrap();
        for (id, source, recorded, revision) in [(1, 1, 100, &first), (2, 2, 200, &second)] {
            conn.execute(
                "INSERT INTO evidence_revisions (id, evidence_id, source_id, recorded_at,
                     format_version, content_hash, occurred_at, remote_repository_id,
                     change_request_uid, actor_is_self, privacy_class, data)
                 VALUES (?1, 1, ?2, ?3, 1, ?4, 0, 1, NULL, 1, 'descriptive', ?5)",
                rusqlite::params![
                    id,
                    source,
                    recorded,
                    revision.content_hash().as_str(),
                    serde_json::to_string(revision).unwrap()
                ],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO evidence_state VALUES (1, 2, 300, 2, 'present', NULL)",
            [],
        )
        .unwrap();
    }
    let v1_before = v1_snapshot(&raw(&db));
    let revision_rows = |conn: &Connection| {
        let mut stmt = conn
            .prepare(
                "SELECT id, evidence_id, recorded_at, format_version, content_hash, occurred_at,
                        remote_repository_id, change_request_uid, actor_is_self, privacy_class,
                        data FROM evidence_revisions ORDER BY id",
            )
            .unwrap();
        let columns = stmt.column_count();
        stmt.query_map([], |row| {
            (0..columns)
                .map(|i| row.get::<_, Value>(i))
                .collect::<Result<Vec<_>, _>>()
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
    };
    let revisions_before = revision_rows(&raw(&db));

    let mut store = open(&db).unwrap();
    // The verified backup holds the v2 evidence too, including the old column.
    let backup = raw(store.pre_migration_backup().unwrap());
    assert_eq!(version(&backup), 2);
    let recorders: Vec<i64> = backup
        .prepare("SELECT source_id FROM evidence_revisions ORDER BY id")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(recorders, [1, 2]);

    assert_eq!(
        v1_snapshot(&store.conn),
        v1_before,
        "tracking data unchanged"
    );
    assert_eq!(
        revision_rows(&store.conn),
        revisions_before,
        "revisions kept"
    );
    let source_column: i64 = store
        .conn
        .query_row(
            "SELECT count(*) FROM pragma_table_info('evidence_revisions') WHERE name = 'source_id'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(source_column, 0);
    let uid = first.item().uid();
    assert_eq!(
        store.revision_provenance(uid).unwrap(),
        [
            (first.content_hash().clone(), vec![EvidenceSourceId(1)]),
            (second.content_hash().clone(), vec![EvidenceSourceId(2)]),
        ]
    );
    let observations = store.evidence_observations(uid).unwrap();
    assert_eq!(observations.len(), 1);
    assert_eq!(observations[0].source, EvidenceSourceId(2));
    assert_eq!(&observations[0].revision, second.content_hash());
    assert_eq!(observations[0].repository.as_ref(), Some(&repo));
    assert_eq!(
        store.current_evidence(uid).unwrap().unwrap().revision,
        second
    );
    let violations: i64 = store
        .conn
        .query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(violations, 0);
    // The append-only trigger survived the rebuild.
    assert!(
        store
            .conn
            .execute("UPDATE evidence_revisions SET recorded_at = 0", [])
            .is_err()
    );

    // Provenance now drives removal: the first recorder only ever saw `first`.
    store
        .remove_evidence_source(
            EvidenceSourceId(1),
            &mut worklog_credentials::MemoryCredentialStore::new(),
        )
        .unwrap();
    assert_eq!(store.evidence_history(uid).unwrap(), [second]);
}

/// Every table and every row, keyed by table name.
fn all_rows(conn: &Connection) -> Vec<(String, Vec<Vec<Value>>)> {
    let mut stmt = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
        .unwrap();
    let tables: Vec<String> = stmt
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    tables
        .into_iter()
        .map(|table| {
            let rows = rows(conn, &table);
            (table, rows)
        })
        .collect()
}

#[test]
fn a_v7_database_upgrades_to_the_latest_version_with_every_row_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("worklog.db");
    create_v1_database(&db);
    {
        let options = StoreOptions::default();
        let mut conn = connection::open(&db, OpenMode::ReadWriteMigrate, options).unwrap();
        assert_eq!(
            migrate_with(&mut conn, options, &MIGRATIONS[..7]).unwrap(),
            [2, 3, 4, 5, 6, 7]
        );
        conn.execute_batch(
            "INSERT INTO projects (id, name, description, created_at, updated_at)
                 VALUES (1, 'Alpha', NULL, 0, 0);
             INSERT INTO project_aliases (project_id, kind, value, match_key, created_at)
                 VALUES (1, 'title_keyword', 'Alpha', 'alpha', 0);
             INSERT INTO activity_project_overrides (activity_id, project_id, created_at)
                 VALUES (1, 1, 0);",
        )
        .unwrap();
    }
    let before = all_rows(&raw(&db));
    assert!(!table_exists(&raw(&db), "activity_category_rules"));

    drop(open(&db).unwrap());

    let after_conn = raw(&db);
    assert_eq!(version(&after_conn), SCHEMA_VERSION);
    let mut after = all_rows(&after_conn);
    for table in [
        "activity_category_rules",
        "allocations",
        "allocation_slices",
        "allocation_evidence",
        "allocation_events",
        "jira_connections",
        "jira_worklogs",
        "jira_worklog_entries",
    ] {
        let added = after.iter().position(|(t, _)| t == table).unwrap();
        assert!(after.remove(added).1.is_empty(), "{table} starts empty");
    }
    assert_eq!(after, before, "every existing row is unchanged");
    let backup = backup_path(&db, "");
    assert_eq!(version(&raw(&backup)), 7);
    assert_eq!(all_rows(&raw(&backup)), before);
}

#[test]
fn a_v9_database_gains_the_jira_tables_and_nothing_else_changes() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("worklog.db");
    create_v1_database(&db);
    {
        let options = StoreOptions::default();
        let mut conn = connection::open(&db, OpenMode::ReadWriteMigrate, options).unwrap();
        assert_eq!(
            migrate_with(&mut conn, options, &MIGRATIONS[..9]).unwrap(),
            [2, 3, 4, 5, 6, 7, 8, 9]
        );
        conn.execute_batch(
            "INSERT INTO projects (id, name, description, created_at, updated_at)
                 VALUES (1, 'Alpha', NULL, 0, 0);
             INSERT INTO evidence_sources (provider, instance, base_url, account_user_id,
                 account_login, credential_name, created_at)
                 VALUES ('github', 'github.com', NULL, 42, 'me',
                         'WorklogAssistant/github/github.com', 0);
             INSERT INTO allocations (id, local_date, time_zone, utc_offset_minutes, project_id,
                 category, note, status, origin, basis, engine_version, created_at, updated_at,
                 approved_at)
                 VALUES (18, '2026-12-08', 'Asia/Jakarta', 420, 1, 'development', 'Überprüfung',
                         'approved', 'manual', '{}', 1, 5, 6, 6),
                        (19, '2026-12-08', 'Asia/Jakarta', 420, NULL, NULL, NULL,
                         'draft', 'manual', '{}', 1, 5, 5, NULL);
             INSERT INTO allocation_slices (allocation_id, source_kind, source_id, start_ms, end_ms)
                 VALUES (18, 'activity', 1, 1, 2), (19, 'idle', 1, 3, 4);
             INSERT INTO allocation_evidence (allocation_id, evidence_uid) VALUES (18, 'uid');
             INSERT INTO allocation_events (allocation_id, at, action) VALUES (18, 5, 'create');",
        )
        .unwrap();
    }
    let before = all_rows(&raw(&db));
    let schema_before = full_schema(&raw(&db));
    let jira_tables = ["jira_connections", "jira_worklog_entries", "jira_worklogs"];

    drop(open(&db).unwrap());

    let conn = raw(&db);
    assert_eq!(version(&conn), SCHEMA_VERSION);
    let (added, kept): (Vec<_>, Vec<_>) = all_rows(&conn)
        .into_iter()
        .partition(|(table, _)| table.starts_with("jira_"));
    assert_eq!(kept, before, "every existing row is unchanged");
    assert_eq!(
        added,
        jira_tables.map(|table| (table.to_owned(), Vec::new())),
        "three new, empty tables"
    );
    let schema_after = full_schema(&conn);
    for object in &schema_before {
        assert!(schema_after.contains(object), "{object:?} is unchanged");
    }
    let backup = backup_path(&db, "");
    assert_eq!(version(&raw(&backup)), 9);
    assert_eq!(all_rows(&raw(&backup)), before);
}
