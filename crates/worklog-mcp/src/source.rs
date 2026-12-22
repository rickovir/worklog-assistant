//! The database, read per call (proposal §2).
//!
//! Every read opens the database with [`OpenMode::ReadOnly`] (no `SQLITE_OPEN_CREATE`,
//! `query_only = ON`, an unknown schema version refused), reads **one** snapshot through
//! `worklog_exporter::document_from_store`, and closes it when the call ends. No
//! connection or transaction is kept between calls, so WAL checkpoints are never held
//! back. A missing file is reported, never created.
//!
//! The reads are synchronous; [`crate::server`] runs them on `spawn_blocking`.

use std::path::{Path, PathBuf};

use chrono::TimeZone;
use thiserror::Error;
use worklog_core::StoreError;
use worklog_exporter::{Contents, DateRange, ExportError, ExportOptions, document_from_store, v1};
use worklog_storage::{OpenMode, SCHEMA_VERSION, SqliteStore, StoreOptions};

use crate::config::Exposure;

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

    /// Opens the database read-only. The store is closed when dropped; keep it no
    /// longer than one call.
    ///
    /// # Errors
    /// [`SourceError::Missing`] when there is no file (checked first, so nothing is ever
    /// created), the schema and busy errors, or [`SourceError::Store`].
    pub fn open(&self) -> Result<SqliteStore, SourceError> {
        if !self.db_path.is_file() {
            return Err(SourceError::Missing {
                path: self.db_path.clone(),
            });
        }
        Ok(SqliteStore::open(
            &self.db_path,
            OpenMode::ReadOnly,
            self.options,
        )?)
    }

    /// Opens and closes the database to report its state.
    #[must_use]
    pub fn probe(&self) -> DatabaseState {
        match self.open() {
            Ok(_) => DatabaseState::Ready,
            Err(SourceError::Missing { .. }) => DatabaseState::Missing,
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
        let store = self.open()?;
        let document = document_from_store(&store, &days, tz, options, self.contents())?;
        drop(store);
        Ok(document)
    }
}
