//! Tracking engine for Worklog Assistant.
//!
//! - [`Engine`] is a deterministic state machine: it turns observations into persisted
//!   activities and idle periods (aggregation, idle/lock/sleep semantics, privacy).
//! - [`Tracker`] runs an [`Engine`] on a background thread, polling the OS sources at the
//!   configured interval while a session is active. Tracking only starts on an explicit
//!   [`TrackerHandle::start`] call.
//! - [`recover_interrupted_sessions`] closes sessions left active by a crash; they are
//!   never resumed.
//!
//! This crate depends only on `worklog-core` (no Tauri, no Win32, no SQLite).
#![forbid(unsafe_code)]

mod engine;
mod recovery;
mod runtime;

pub use engine::{CurrentSegment, Engine, EngineError, Observation, TrackerStatus};
pub use recovery::{RECOVERY_STALE_AFTER, recover_interrupted_sessions};
pub use runtime::{Tracker, TrackerError, TrackerEvent, TrackerHandle};
