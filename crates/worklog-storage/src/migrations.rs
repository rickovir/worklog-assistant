//! Versioned schema migrations tracked in `PRAGMA user_version`.
//!
//! Migrations run inside one `BEGIN IMMEDIATE` transaction that re-reads the version
//! first, so two processes starting at the same time cannot both apply them.
//! Never edit a released migration; append a new one.

use rusqlite::{Connection, Transaction};
use worklog_core::StoreError;

use crate::connection::{StoreOptions, map_err, write};

/// Ordered migrations; migration `i` brings the schema to version `i + 1`.
const MIGRATIONS: &[&str] = &[
    // 0001: initial schema (ADR-0004).
    r"
    CREATE TABLE tracking_sessions (
        id                INTEGER PRIMARY KEY,
        started_at        INTEGER NOT NULL,
        ended_at          INTEGER,
        last_heartbeat_at INTEGER NOT NULL,
        status            TEXT    NOT NULL CHECK (status IN ('active', 'stopped', 'interrupted')),
        CHECK (ended_at IS NULL OR ended_at >= started_at),
        CHECK (last_heartbeat_at >= started_at),
        CHECK ((status = 'active') = (ended_at IS NULL))
    );
    -- At most one active session across every process sharing this database.
    CREATE UNIQUE INDEX ux_one_active_session
        ON tracking_sessions (status) WHERE status = 'active';

    CREATE TABLE activities (
        id              INTEGER PRIMARY KEY,
        session_id      INTEGER NOT NULL REFERENCES tracking_sessions (id) ON DELETE CASCADE,
        started_at      INTEGER NOT NULL,
        ended_at        INTEGER NOT NULL,
        pid             INTEGER,
        process_name    TEXT,
        executable_path TEXT,
        window_title    TEXT,
        title_state     TEXT    NOT NULL
            CHECK (title_state IN ('full', 'redacted', 'excluded', 'unavailable')),
        CHECK (ended_at >= started_at),
        CHECK (title_state = 'full' OR window_title IS NULL),
        CHECK (title_state <> 'excluded'
               OR (pid IS NULL AND process_name IS NULL AND executable_path IS NULL))
    );
    CREATE INDEX ix_activities_session_start ON activities (session_id, started_at);

    CREATE TABLE idle_periods (
        id         INTEGER PRIMARY KEY,
        session_id INTEGER NOT NULL REFERENCES tracking_sessions (id) ON DELETE CASCADE,
        started_at INTEGER NOT NULL,
        ended_at   INTEGER NOT NULL,
        reason     TEXT    NOT NULL CHECK (reason IN ('inactivity', 'locked')),
        CHECK (ended_at >= started_at)
    );
    CREATE INDEX ix_idle_periods_session_start ON idle_periods (session_id, started_at);

    CREATE TABLE privacy_rules (
        id         INTEGER PRIMARY KEY,
        match_kind TEXT    NOT NULL
            CHECK (match_kind IN ('process_name', 'executable_path', 'title_contains')),
        pattern    TEXT    NOT NULL CHECK (length(trim(pattern)) > 0),
        action     TEXT    NOT NULL CHECK (action IN ('exclude', 'redact_title')),
        enabled    INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
        created_at INTEGER NOT NULL
    );

    CREATE TABLE settings (
        key   TEXT PRIMARY KEY,
        value TEXT NOT NULL
    ) WITHOUT ROWID;
    ",
];

/// Schema version this build reads and writes.
pub const SCHEMA_VERSION: i64 = MIGRATIONS.len() as i64;

fn version(conn: &Connection) -> Result<i64, StoreError> {
    conn.query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(map_err)
}

/// Applies pending migrations.
pub(crate) fn migrate(conn: &mut Connection, options: StoreOptions) -> Result<(), StoreError> {
    write(conn, options, |tx: &Transaction<'_>| {
        let current = version(tx)?;
        if current > SCHEMA_VERSION {
            return Err(StoreError::SchemaVersion {
                found: current,
                expected: SCHEMA_VERSION,
            });
        }
        let start = usize::try_from(current).map_err(|_| StoreError::SchemaVersion {
            found: current,
            expected: SCHEMA_VERSION,
        })?;
        for (index, sql) in MIGRATIONS.iter().enumerate().skip(start) {
            tx.execute_batch(sql).map_err(map_err)?;
            tracing::info!(version = index + 1, "applied schema migration");
        }
        tx.pragma_update(None, "user_version", SCHEMA_VERSION)
            .map_err(map_err)?;
        Ok(())
    })
}

/// Fails unless the schema is exactly [`SCHEMA_VERSION`].
pub(crate) fn verify(conn: &Connection) -> Result<(), StoreError> {
    let found = version(conn)?;
    if found == SCHEMA_VERSION {
        Ok(())
    } else {
        Err(StoreError::SchemaVersion {
            found,
            expected: SCHEMA_VERSION,
        })
    }
}
