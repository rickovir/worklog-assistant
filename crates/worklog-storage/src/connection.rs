//! Connection setup, write transactions and SQLite error mapping.

use std::path::Path;
use std::thread;
use std::time::Duration;

use rusqlite::config::DbConfig;
use rusqlite::{Connection, ErrorCode, OpenFlags, Transaction, TransactionBehavior};
use worklog_core::StoreError;

/// How a connection is opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenMode {
    /// Read and write; applies pending migrations. Used by the desktop app, which owns
    /// the schema.
    ReadWriteMigrate,
    /// Read only (`query_only`); refuses a schema version it does not know. For readers in
    /// the app itself. The file is opened read-write, so closing the last connection still
    /// checkpoints, as SQLite does for any connection.
    ReadOnly,
    /// For another program reading while the app has the database open (its `-wal` and
    /// `-shm` exist): the file itself is opened read-only and closing never checkpoints or
    /// deletes the WAL (ADR-0021). SQLite may still create a missing `-wal` or `-shm`, so
    /// the caller checks that both exist.
    Observer,
    /// For another program reading while nothing has the database open (there is no
    /// `-wal`): reads the main file alone, takes no locks and creates no file. The caller
    /// must check that the file did not change during the read.
    Immutable,
}

impl OpenMode {
    /// Whether the connection may write and migrate.
    const fn writes(self) -> bool {
        matches!(self, Self::ReadWriteMigrate)
    }
}

/// Tunables for a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoreOptions {
    /// How long SQLite itself waits for a lock before returning `SQLITE_BUSY`.
    pub busy_timeout: Duration,
    /// Extra attempts after `SQLITE_BUSY`/`SQLITE_LOCKED` survives the busy timeout.
    pub max_busy_retries: u32,
    /// Delay before the first retry; doubles on each further retry.
    pub retry_backoff: Duration,
}

impl Default for StoreOptions {
    fn default() -> Self {
        Self {
            busy_timeout: Duration::from_secs(5),
            max_busy_retries: 3,
            retry_backoff: Duration::from_millis(50),
        }
    }
}

/// Opens and configures a connection to `path`.
pub(crate) fn open(
    path: &Path,
    mode: OpenMode,
    options: StoreOptions,
) -> Result<Connection, StoreError> {
    let flags = match mode {
        OpenMode::ReadWriteMigrate => {
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE
        }
        OpenMode::ReadOnly => OpenFlags::SQLITE_OPEN_READ_WRITE,
        OpenMode::Observer | OpenMode::Immutable => OpenFlags::SQLITE_OPEN_READ_ONLY,
    } | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_URI;
    let conn = if mode == OpenMode::Immutable {
        Connection::open_with_flags(immutable_uri(path)?, flags)
    } else {
        Connection::open_with_flags(path, flags)
    }
    .map_err(map_err)?;
    if mode == OpenMode::Observer {
        conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)
            .map_err(map_err)?;
    }
    configure(&conn, mode, options)?;
    Ok(conn)
}

/// `path` as an SQLite URI with `immutable=1`, the only way to ask for it.
fn immutable_uri(path: &Path) -> Result<String, StoreError> {
    let text = path
        .to_str()
        .ok_or_else(|| StoreError::InvalidData("the database path is not valid Unicode".into()))?;
    let text = if cfg!(windows) {
        text.replace('\\', "/")
    } else {
        text.to_owned()
    };
    let mut uri = String::from(if text.starts_with('/') {
        "file://"
    } else if text.as_bytes().get(1) == Some(&b':') {
        "file:///"
    } else {
        "file:"
    });
    for c in text.chars() {
        match c {
            '%' => uri.push_str("%25"),
            '?' => uri.push_str("%3f"),
            '#' => uri.push_str("%23"),
            c => uri.push(c),
        }
    }
    uri.push_str("?immutable=1");
    Ok(uri)
}

/// Opens a private in-memory database (tests and tools).
pub(crate) fn open_in_memory(options: StoreOptions) -> Result<Connection, StoreError> {
    let conn = Connection::open_in_memory().map_err(map_err)?;
    configure(&conn, OpenMode::ReadWriteMigrate, options)?;
    Ok(conn)
}

fn configure(conn: &Connection, mode: OpenMode, options: StoreOptions) -> Result<(), StoreError> {
    conn.busy_timeout(options.busy_timeout).map_err(map_err)?;
    // WAL lets readers in other processes proceed while one writer commits. The mode is
    // persistent in the file; setting it is a no-op once done.
    if mode == OpenMode::ReadWriteMigrate {
        with_busy_retry(options, || {
            conn.query_row("PRAGMA journal_mode = WAL", [], |row| {
                row.get::<_, String>(0)
            })
            .map_err(map_err)
        })?;
    }
    conn.pragma_update(None, "foreign_keys", true)
        .map_err(map_err)?;
    conn.pragma_update(None, "synchronous", "NORMAL")
        .map_err(map_err)?;
    if !mode.writes() {
        conn.pragma_update(None, "query_only", true)
            .map_err(map_err)?;
    }
    Ok(())
}

/// Runs `op` in a `BEGIN IMMEDIATE` transaction and commits it. `BEGIN IMMEDIATE` takes
/// the write lock up front, so two connections can never deadlock upgrading from a read
/// lock (a case where `busy_timeout` does not help). `SQLITE_BUSY` that outlasts the busy
/// timeout is retried with exponential backoff, then surfaces as [`StoreError::Busy`].
pub(crate) fn write<T>(
    conn: &mut Connection,
    options: StoreOptions,
    mut op: impl FnMut(&Transaction<'_>) -> Result<T, StoreError>,
) -> Result<T, StoreError> {
    with_busy_retry(options, || {
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_err)?;
        let value = op(&tx)?;
        tx.commit().map_err(map_err)?;
        Ok(value)
    })
}

fn with_busy_retry<T>(
    options: StoreOptions,
    mut op: impl FnMut() -> Result<T, StoreError>,
) -> Result<T, StoreError> {
    let mut delay = options.retry_backoff;
    let mut attempt = 0;
    loop {
        match op() {
            Err(StoreError::Busy) if attempt < options.max_busy_retries => {
                attempt += 1;
                tracing::warn!(attempt, "database busy, retrying");
                thread::sleep(delay);
                delay = delay.saturating_mul(2);
            }
            result => return result,
        }
    }
}

/// Maps a rusqlite error to the domain error, recognising lock contention and the
/// one-active-session constraint.
pub(crate) fn map_err(err: rusqlite::Error) -> StoreError {
    match err.sqlite_error_code() {
        Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => StoreError::Busy,
        Some(ErrorCode::ConstraintViolation)
            if err.to_string().contains("tracking_sessions.status") =>
        {
            StoreError::ActiveSessionExists
        }
        _ => StoreError::Backend(Box::new(err)),
    }
}
