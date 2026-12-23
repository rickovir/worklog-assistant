//! Verified backup taken before a schema upgrade (ADR-0010).
//!
//! Before an existing database is migrated, it is copied with `VACUUM INTO` (a
//! consistent copy that includes committed WAL content) and the copy is verified
//! independently:
//! - `PRAGMA integrity_check` returns `ok`;
//! - its `user_version` equals the database's;
//! - every table has exactly the same rows as the database.
//!
//! If any check fails, the copy is removed and the migration does not run.

use std::fmt;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags};
use worklog_core::StoreError;

use crate::connection::map_err;
use crate::migrations::stored_version;

/// Called on the backup file after it is written and before it is verified. Production
/// passes [`no_fault`]; tests use it to inject a damaged backup.
pub(crate) type BackupFault<'a> = &'a dyn Fn(&Path);

/// The production [`BackupFault`]: leaves the backup alone.
pub(crate) fn no_fault(_: &Path) {}

/// Why a pre-migration backup was not accepted.
#[derive(Debug)]
pub struct BackupError(String);

impl fmt::Display for BackupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "pre-migration backup failed: {}", self.0)
    }
}

impl std::error::Error for BackupError {}

fn fail(message: impl Into<String>) -> StoreError {
    StoreError::Backend(Box::new(BackupError(message.into())))
}

/// Creates and verifies a backup when `conn` holds an existing database older than
/// `target`. Returns the backup path, or `None` for a new or already-current database.
pub(crate) fn backup_before_upgrade(
    conn: &Connection,
    db_path: &Path,
    target: i64,
    fault: BackupFault<'_>,
) -> Result<Option<PathBuf>, StoreError> {
    let current = stored_version(conn)?;
    if current == 0 || current >= target {
        return Ok(None);
    }
    let backup = available_path(db_path, target)?;
    match create_and_verify(conn, &backup, current, fault) {
        Ok(()) => {
            tracing::info!(
                from = current,
                to = target,
                "created verified pre-migration backup"
            );
            Ok(Some(backup))
        }
        Err(err) => {
            remove_quietly(&backup);
            Err(as_backup_error(err))
        }
    }
}

/// Makes a failure of SQLite while copying, such as a full disk, recognisable as a failed
/// backup. A locked database stays [`StoreError::Busy`].
fn as_backup_error(err: StoreError) -> StoreError {
    match err {
        StoreError::Backend(source) if !source.is::<BackupError>() => fail(source.to_string()),
        other => other,
    }
}

/// `<db file name>.pre-v<target>.bak`, or `…-2.bak`, `…-3.bak` if taken: an earlier
/// backup is never overwritten.
fn available_path(db_path: &Path, target: i64) -> Result<PathBuf, StoreError> {
    let name = db_path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| fail("database path has no UTF-8 file name"))?;
    for attempt in 1..=100u32 {
        let suffix = if attempt == 1 {
            String::new()
        } else {
            format!("-{attempt}")
        };
        let candidate = db_path.with_file_name(format!("{name}.pre-v{target}{suffix}.bak"));
        if !candidate.exists() {
            return Ok(candidate);
        }
    }
    Err(fail("too many existing backups"))
}

fn create_and_verify(
    conn: &Connection,
    backup: &Path,
    version: i64,
    fault: BackupFault<'_>,
) -> Result<(), StoreError> {
    let backup_str = backup
        .to_str()
        .ok_or_else(|| fail("backup path is not UTF-8"))?;
    conn.execute("VACUUM INTO ?1", [backup_str])
        .map_err(map_err)?;
    fault(backup);

    // Verify through a separate connection to the copy only.
    {
        let copy = Connection::open_with_flags(backup, OpenFlags::SQLITE_OPEN_READ_WRITE)
            .map_err(map_err)?;
        // A standalone file: no WAL sidecar files next to the backup.
        copy.query_row("PRAGMA journal_mode = DELETE", [], |row| {
            row.get::<_, String>(0)
        })
        .map_err(map_err)?;
        let integrity: String = copy
            .query_row("PRAGMA integrity_check", [], |row| row.get(0))
            .map_err(map_err)?;
        if integrity != "ok" {
            return Err(fail("integrity check of the copy did not pass"));
        }
        let copy_version = stored_version(&copy)?;
        if copy_version != version {
            return Err(fail(format!(
                "copy has schema version {copy_version}, expected {version}"
            )));
        }
    }

    // Compare every table row for row.
    conn.execute("ATTACH DATABASE ?1 AS pre_migration_backup", [backup_str])
        .map_err(map_err)?;
    let compared = compare_tables(conn);
    let detached = conn
        .execute("DETACH DATABASE pre_migration_backup", [])
        .map_err(map_err);
    compared?;
    detached?;
    Ok(())
}

fn compare_tables(conn: &Connection) -> Result<(), StoreError> {
    let tables: Vec<String> = {
        let mut stmt = conn
            .prepare(
                "SELECT name FROM main.sqlite_master
                 WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
            )
            .map_err(map_err)?;
        let rows = stmt.query_map([], |row| row.get(0)).map_err(map_err)?;
        rows.collect::<Result<_, _>>().map_err(map_err)?
    };
    let copied: i64 = conn
        .query_row(
            "SELECT count(*) FROM pre_migration_backup.sqlite_master
             WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
            [],
            |row| row.get(0),
        )
        .map_err(map_err)?;
    if usize::try_from(copied).ok() != Some(tables.len()) {
        return Err(fail("the copy has a different set of tables"));
    }
    for table in &tables {
        // Equal counts plus empty differences both ways means identical rows (every
        // table has a primary key, so rows are distinct).
        let sql = format!(
            "SELECT (SELECT count(*) FROM main.\"{table}\"),
                    (SELECT count(*) FROM pre_migration_backup.\"{table}\"),
                    (SELECT count(*) FROM (SELECT * FROM main.\"{table}\"
                                           EXCEPT SELECT * FROM pre_migration_backup.\"{table}\")),
                    (SELECT count(*) FROM (SELECT * FROM pre_migration_backup.\"{table}\"
                                           EXCEPT SELECT * FROM main.\"{table}\"))"
        );
        let (main, copy, missing, extra): (i64, i64, i64, i64) = conn
            .query_row(&sql, [], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })
            .map_err(|_| fail(format!("table {table} could not be compared")))?;
        if main != copy || missing != 0 || extra != 0 {
            return Err(fail(format!("table {table} differs in the copy")));
        }
    }
    Ok(())
}

fn remove_quietly(path: &Path) {
    let name = path.as_os_str().to_string_lossy().into_owned();
    let candidates =
        ["", "-journal", "-wal", "-shm"].map(|suffix| PathBuf::from(format!("{name}{suffix}")));
    for candidate in candidates {
        if candidate.exists()
            && let Err(err) = std::fs::remove_file(&candidate)
        {
            tracing::warn!(error = %err, "could not remove a rejected backup file");
        }
    }
}
