//! The database, read per call (proposal §2).
//!
//! Every read opens the database read-only (an unknown schema version is refused), reads
//! **one** snapshot through `worklog_exporter::document_from_store`, and closes it when the
//! call ends. No connection or transaction is kept between calls, so WAL checkpoints are
//! never held back. A missing file is reported, never created.
//!
//! # Never touching the app's files
//!
//! Claude Desktop is a packaged app: Windows gives the programs it starts private copies of
//! files under `%APPDATA%`, and puts files they create there too. A private `worklog.db`,
//! `-wal` or `-shm` next to the app's real ones makes SQLite mix two databases, and a
//! checkpoint then loses rows the app has saved (ADR-0021, "Claude Desktop's container").
//! Therefore:
//! - a database with a file in a package's private storage is refused;
//! - with a `-wal`, the app has the database open: [`OpenMode::Observer`] shares its files
//!   and never checkpoints. Both files are held open until SQLite has them, so that they
//!   cannot disappear and be created anew;
//! - without a `-wal`, the main file is complete: [`OpenMode::Immutable`] reads it alone and
//!   creates nothing. A read during which the database changed is repeated.
//!
//! The reads are synchronous; [`crate::server`] runs them on `spawn_blocking`.

use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::thread;
use std::time::{Duration, SystemTime};

use chrono::TimeZone;
use thiserror::Error;
use worklog_core::StoreError;
use worklog_exporter::{Contents, DateRange, ExportError, ExportOptions, document_from_store, v1};
use worklog_storage::{OpenMode, SCHEMA_VERSION, SqliteStore, StoreOptions};

use crate::config::Exposure;

/// Attempts to open or read while the app is starting, stopping or writing.
const ATTEMPTS: u32 = 5;
/// Pause between them.
const RETRY_DELAY: Duration = Duration::from_millis(100);

/// Why a tool could not read the database. Every message says what to do.
#[derive(Debug, Error)]
pub enum SourceError {
    /// No file at the configured path. Nothing is created.
    #[error(
        "No Worklog Assistant database found at {}; start the app once, or pass --db with the right path",
        path.display()
    )]
    Missing {
        /// The configured path.
        path: PathBuf,
    },
    /// Windows shows this process a package's private copy instead of the app's file.
    #[error(
        "Not read, to protect your data: Claude Desktop shows worklog-mcp a private copy of the Worklog Assistant database instead of the real one. Use Claude Code in a normal terminal window, or see \"Use with Claude\" in the README"
    )]
    Redirected,
    /// The app migrated the database past what this server knows.
    #[error(
        "Worklog Assistant was updated; update worklog-mcp to the same version (database schema {found}, this server reads {expected})"
    )]
    ServerOutdated {
        /// Version in the database.
        found: i64,
        /// Version this server reads.
        expected: i64,
    },
    /// The database is older than this server: the app has not migrated it yet.
    #[error(
        "The Worklog Assistant database is older than worklog-mcp; start the updated app once so it can upgrade the database (database schema {found}, this server reads {expected})"
    )]
    DatabaseOutdated {
        /// Version in the database.
        found: i64,
        /// Version this server reads.
        expected: i64,
    },
    /// The database stayed locked after the busy timeout and retries.
    #[error("The Worklog Assistant database is busy; try again in a moment")]
    Busy,
    /// The dates could not be resolved to day windows.
    #[error("{0}")]
    Range(#[from] ExportError),
    /// Any other storage failure.
    #[error("Could not read the Worklog Assistant database: {0}")]
    Store(StoreError),
}

impl From<StoreError> for SourceError {
    fn from(err: StoreError) -> Self {
        match err {
            StoreError::Busy => Self::Busy,
            StoreError::SchemaVersion { found, expected } if found > expected => {
                Self::ServerOutdated { found, expected }
            }
            StoreError::SchemaVersion { found, expected } => {
                Self::DatabaseOutdated { found, expected }
            }
            other => Self::Store(other),
        }
    }
}

/// What `get_status` says about the database.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DatabaseState {
    /// Found, with the schema version this server reads.
    Ready,
    /// No file at the configured path.
    Missing,
    /// A private copy in a package's storage, not the app's file.
    Redirected,
    /// Newer than this server (the app was updated).
    ServerOutdated {
        /// Version in the database.
        found: i64,
    },
    /// Older than this server (the app has not upgraded it yet).
    DatabaseOutdated {
        /// Version in the database.
        found: i64,
    },
    /// Locked after the busy timeout.
    Busy,
    /// Present but not readable for another reason.
    Unreadable,
}

/// The configured database and exposure. Holds no connection.
#[derive(Debug, Clone)]
pub struct Source {
    db_path: PathBuf,
    exposure: Exposure,
    options: StoreOptions,
}

impl Source {
    /// A source for `db_path`. Nothing is opened until a read.
    #[must_use]
    pub fn new(db_path: PathBuf, exposure: Exposure) -> Self {
        Self {
            db_path,
            exposure,
            options: StoreOptions::default(),
        }
    }

    /// The configured path.
    #[must_use]
    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    /// What is exposed.
    #[must_use]
    pub const fn exposure(&self) -> Exposure {
        self.exposure
    }

    /// The document contents every read builds: approved entries (1.1), plus your
    /// development activity (1.2) only with `--include-development-activity`.
    #[must_use]
    pub const fn contents(&self) -> Contents {
        if self.exposure.development_activity {
            Contents::EntriesAndActivity
        } else {
            Contents::Entries
        }
    }

    /// The schema version this server reads.
    #[must_use]
    pub const fn expected_schema_version() -> i64 {
        SCHEMA_VERSION
    }

    /// Opens the database read-only, without creating or changing any file. The store is
    /// closed when dropped; keep it no longer than one call.
    ///
    /// # Errors
    /// [`SourceError::Missing`] when there is no file, [`SourceError::Redirected`] for a
    /// private copy (both checked first), the schema and busy errors, or
    /// [`SourceError::Store`].
    pub fn open(&self) -> Result<SqliteStore, SourceError> {
        self.open_unchanged().map(|(store, _)| store)
    }

    /// [`Self::open`], with the state of the main file when it is read alone: the read is
    /// good only if [`Self::is_unchanged`] afterwards.
    fn open_unchanged(&self) -> Result<(SqliteStore, Option<FileState>), SourceError> {
        if !self.db_path.is_file() {
            return Err(SourceError::Missing {
                path: self.db_path.clone(),
            });
        }
        let (wal, shm) = (self.beside("-wal"), self.beside("-shm"));
        for attempt in 1.. {
            for file in [&self.db_path, &wal, &shm] {
                refuse_private_copy(file)?;
            }
            let before = FileState::of(&self.db_path);
            let Some(_wal) = hold(&wal)? else {
                let store = SqliteStore::open(&self.db_path, OpenMode::Immutable, self.options);
                // The app may have opened, migrated or closed the database meanwhile.
                if self.is_unchanged(before) {
                    return Ok((store?, Some(before)));
                }
                retry(attempt)?;
                continue;
            };
            // A WAL without its index: the app is just opening or closing the database.
            let Some(_shm) = hold(&shm)? else {
                retry(attempt)?;
                continue;
            };
            // Checking the schema version makes SQLite open both files.
            let store = SqliteStore::open(&self.db_path, OpenMode::Observer, self.options)?;
            return Ok((store, None));
        }
        Err(SourceError::Busy)
    }

    /// The database's file with `suffix` (`-wal`, `-shm`).
    fn beside(&self, suffix: &str) -> PathBuf {
        let mut path = self.db_path.clone().into_os_string();
        path.push(suffix);
        path.into()
    }

    /// Whether the main file is still as `before` and still complete on its own.
    fn is_unchanged(&self, before: FileState) -> bool {
        !self.beside("-wal").exists() && FileState::of(&self.db_path) == before
    }

    /// Opens and closes the database to report its state.
    #[must_use]
    pub fn probe(&self) -> DatabaseState {
        match self.open() {
            Ok(_) => DatabaseState::Ready,
            Err(SourceError::Missing { .. }) => DatabaseState::Missing,
            Err(SourceError::Redirected) => DatabaseState::Redirected,
            Err(SourceError::ServerOutdated { found, .. }) => {
                DatabaseState::ServerOutdated { found }
            }
            Err(SourceError::DatabaseOutdated { found, .. }) => {
                DatabaseState::DatabaseOutdated { found }
            }
            Err(SourceError::Busy) => DatabaseState::Busy,
            Err(SourceError::Range(_) | SourceError::Store(_)) => DatabaseState::Unreadable,
        }
    }

    /// Reads `range` in one snapshot and builds the export document (1.1, or 1.2 with
    /// development activity), exactly as the desktop export builds it. Privacy settings
    /// of the app are already applied; [`crate::query::expose`] applies the server's
    /// flags on top.
    ///
    /// # Errors
    /// See [`Self::open`]; also [`SourceError::Range`] for dates at the edge of chrono's
    /// range.
    pub fn read<Tz: TimeZone>(
        &self,
        range: DateRange,
        tz: &Tz,
        options: &ExportOptions,
    ) -> Result<v1::ExportDocument, SourceError> {
        let days = range.resolve(tz)?;
        for attempt in 1.. {
            let (store, alone) = self.open_unchanged()?;
            let document = document_from_store(&store, &days, tz, options, self.contents());
            drop(store);
            if alone.is_none_or(|before| self.is_unchanged(before)) {
                return Ok(document?);
            }
            retry(attempt)?;
        }
        Err(SourceError::Busy)
    }
}

/// Size and time of the main file; any checkpoint changes them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileState(Option<(u64, SystemTime)>);

impl FileState {
    fn of(path: &Path) -> Self {
        let state = path
            .metadata()
            .and_then(|meta| Ok((meta.len(), meta.modified()?)));
        Self(state.ok())
    }
}

/// Waits before the next attempt, or gives up after the last one.
fn retry(attempt: u32) -> Result<(), SourceError> {
    if attempt >= ATTEMPTS {
        return Err(SourceError::Busy);
    }
    thread::sleep(RETRY_DELAY);
    Ok(())
}

/// Opens an existing file so that it cannot be deleted while held; `None` if there is none.
fn hold(path: &Path) -> Result<Option<File>, SourceError> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_SHARE_READ | FILE_SHARE_WRITE, as SQLite opens its files; not DELETE.
        options.share_mode(0x1 | 0x2);
    }
    match options.open(path) {
        Ok(file) => Ok(Some(file)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(SourceError::Store(StoreError::Backend(Box::new(err)))),
    }
}

/// Refuses `path` if the file behind it is in a package's private storage. The process has
/// no package identity to ask for, but the resolved path of the file tells.
fn refuse_private_copy(path: &Path) -> Result<(), SourceError> {
    match path.canonicalize() {
        Ok(real) if is_package_storage(&real) => Err(SourceError::Redirected),
        Ok(_) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(SourceError::Store(StoreError::Backend(Box::new(err)))),
    }
}

/// Whether `path` is under `…\Packages\<package>\LocalCache`.
fn is_package_storage(path: &Path) -> bool {
    let names: Vec<&OsStr> = path
        .components()
        .filter_map(|part| match part {
            Component::Normal(name) => Some(name),
            _ => None,
        })
        .collect();
    names.windows(3).any(|part| {
        part[0].eq_ignore_ascii_case("Packages") && part[2].eq_ignore_ascii_case("LocalCache")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_storage_is_recognised_by_its_path() {
        for private in [
            r"\\?\C:\Users\me\AppData\Local\Packages\Claude_x\LocalCache\Roaming\app\worklog.db",
            r"C:\Users\me\AppData\Local\packages\Other_y\localcache\Local\worklog.db",
        ] {
            assert!(is_package_storage(Path::new(private)), "{private}");
        }
        for real in [
            r"C:\Users\me\AppData\Roaming\com.worklogassistant.desktop\worklog.db",
            r"C:\Packages\worklog.db",
            r"C:\Packages\LocalCache\worklog.db",
        ] {
            assert!(!is_package_storage(Path::new(real)), "{real}");
        }
    }

    #[test]
    fn a_read_alone_is_not_trusted_once_the_app_opened_or_changed_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let source = Source::new(dir.path().join("worklog.db"), Exposure::default());
        std::fs::write(source.db_path(), b"one").unwrap();
        let before = FileState::of(source.db_path());
        assert!(source.is_unchanged(before));
        std::fs::write(source.db_path(), b"three").unwrap();
        assert!(!source.is_unchanged(before));
        let before = FileState::of(source.db_path());
        std::fs::write(source.beside("-wal"), b"").unwrap();
        assert!(!source.is_unchanged(before));
    }
}
