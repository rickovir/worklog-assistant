//! Error types shared across ports.

use thiserror::Error;

/// Failure while reading OS state (foreground window, input, lock state).
#[derive(Debug, Error)]
pub enum SourceError {
    /// The operating system call failed; the message names the call.
    #[error("os call failed: {0}")]
    Os(String),
    /// The source is not available on this platform.
    #[error("not supported on this platform")]
    Unsupported,
}

/// Failure while reading or writing persisted state.
#[derive(Debug, Error)]
pub enum StoreError {
    /// The database stayed locked by another connection or process after retries.
    #[error("database is busy")]
    Busy,
    /// Another tracking session is already active (possibly in another process).
    #[error("a tracking session is already active")]
    ActiveSessionExists,
    /// The referenced row does not exist.
    #[error("{entity} {id} not found")]
    NotFound {
        /// Table or entity name.
        entity: &'static str,
        /// Row id that was looked up.
        id: i64,
    },
    /// The schema on disk is newer or older than this build understands.
    #[error("unsupported schema version {found} (expected {expected})")]
    SchemaVersion {
        /// Version found in the database.
        found: i64,
        /// Version this build expects.
        expected: i64,
    },
    /// Stored data could not be mapped to the domain model.
    #[error("invalid stored data: {0}")]
    InvalidData(String),
    /// Any other backend failure.
    #[error("storage backend error")]
    Backend(#[source] Box<dyn std::error::Error + Send + Sync>),
}
