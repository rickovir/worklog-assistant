//! Typed command errors, serialized to the frontend as `{ kind, message }`.

use serde::ser::SerializeStruct;
use serde::{Serialize, Serializer};
use thiserror::Error;
use worklog_core::{RuleError, StoreError};
use worklog_exporter::ExportError;
use worklog_storage::{
    AllocationError, CategoryRuleStoreError, JiraConnectionError, JiraWorklogError,
};
use worklog_tracker::{EngineError, TrackerError};

/// Error returned by every Tauri command.
#[derive(Debug, Error)]
pub enum CommandError {
    /// A session is already running in this app.
    #[error("tracking is already running")]
    AlreadyRunning,
    /// No session is running.
    #[error("tracking is not running")]
    NotRunning,
    /// Another process (or a recently crashed one) holds the active session.
    #[error("another session is already active; if the app just crashed, try again in a minute")]
    ActiveSessionExists,
    /// The database stayed locked.
    #[error("the database is busy; please try again")]
    Busy,
    /// The request was invalid.
    #[error("{0}")]
    InvalidInput(String),
    /// Anything else.
    #[error("{0}")]
    Internal(String),
}

impl CommandError {
    const fn kind(&self) -> &'static str {
        match self {
            Self::AlreadyRunning => "already_running",
            Self::NotRunning => "not_running",
            Self::ActiveSessionExists => "active_session_exists",
            Self::Busy => "busy",
            Self::InvalidInput(_) => "invalid_input",
            Self::Internal(_) => "internal",
        }
    }
}

impl Serialize for CommandError {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut state = serializer.serialize_struct("CommandError", 2)?;
        state.serialize_field("kind", self.kind())?;
        state.serialize_field("message", &self.to_string())?;
        state.end()
    }
}

impl From<StoreError> for CommandError {
    fn from(err: StoreError) -> Self {
        match err {
            StoreError::Busy => Self::Busy,
            StoreError::ActiveSessionExists => Self::ActiveSessionExists,
            StoreError::NotFound { entity, id } => {
                Self::InvalidInput(format!("{entity} {id} not found"))
            }
            other => {
                tracing::error!(error = %other, "storage error");
                Self::Internal(other.to_string())
            }
        }
    }
}

impl From<EngineError> for CommandError {
    fn from(err: EngineError) -> Self {
        match err {
            EngineError::AlreadyRunning => Self::AlreadyRunning,
            EngineError::NotRunning | EngineError::SessionLost => Self::NotRunning,
            EngineError::Store(store) => store.into(),
        }
    }
}

impl From<TrackerError> for CommandError {
    fn from(err: TrackerError) -> Self {
        match err {
            TrackerError::Engine(engine) => engine.into(),
            TrackerError::ThreadGone => Self::Internal("tracker is not running".into()),
        }
    }
}

impl From<RuleError> for CommandError {
    fn from(err: RuleError) -> Self {
        Self::InvalidInput(err.to_string())
    }
}

impl From<JiraWorklogError> for CommandError {
    fn from(err: JiraWorklogError) -> Self {
        match err {
            JiraWorklogError::Store(store) => store.into(),
            other => Self::InvalidInput(other.to_string()),
        }
    }
}

impl From<CategoryRuleStoreError> for CommandError {
    fn from(err: CategoryRuleStoreError) -> Self {
        match err {
            CategoryRuleStoreError::Store(store) => store.into(),
            other => Self::InvalidInput(other.to_string()),
        }
    }
}

impl From<AllocationError> for CommandError {
    fn from(err: AllocationError) -> Self {
        match err {
            AllocationError::Store(store) => store.into(),
            other => Self::InvalidInput(other.to_string()),
        }
    }
}

impl From<JiraConnectionError> for CommandError {
    fn from(err: JiraConnectionError) -> Self {
        match err {
            JiraConnectionError::Store(store) => store.into(),
            other => Self::InvalidInput(other.to_string()),
        }
    }
}

impl From<ExportError> for CommandError {
    fn from(err: ExportError) -> Self {
        match err {
            ExportError::InvalidRange { .. }
            | ExportError::RangeTooLong { .. }
            | ExportError::Report(_) => Self::InvalidInput(err.to_string()),
            ExportError::Io { .. } | ExportError::Serialize(_) => {
                tracing::error!(error = %err, "export failed");
                Self::Internal(err.to_string())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializes_as_kind_and_message() {
        let json =
            serde_json::to_value(CommandError::from(StoreError::ActiveSessionExists)).unwrap();
        assert_eq!(json["kind"], "active_session_exists");
        assert!(json["message"].as_str().unwrap().contains("already active"));
    }
}
