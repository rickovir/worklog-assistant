//! Managed application state.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use worklog_core::{TrackerConfig, TrackingSession};
use worklog_tracker::TrackerHandle;

use crate::drafting::Drafting;

/// State managed by Tauri. Command handlers open their own short-lived database
/// connections; the tracker thread owns its own (ADR-0003).
#[derive(Debug)]
pub struct AppState {
    /// Handle to the tracker thread (shared so blocking calls can move to a worker).
    pub tracker: Arc<TrackerHandle>,
    /// Tracker timing; the dashboard uses its gap threshold.
    pub config: TrackerConfig,
    /// Path of the SQLite database.
    pub db_path: PathBuf,
    /// Sessions closed by startup recovery, shown once to the user.
    pub recovered: Mutex<Vec<TrackingSession>>,
    /// Held while a Git sync runs, so only one runs at a time.
    pub git_sync: Arc<Mutex<()>>,
    /// Held while a GitHub sync runs (or a connection is removed), one at a time.
    pub github_sync: Arc<Mutex<()>>,
    /// Held while a GitLab sync runs (or a connection is removed), one at a time.
    pub gitlab_sync: Arc<Mutex<()>>,
    /// The worklog draft open in the Log to Jira dialog, in memory only.
    pub drafting: Arc<Drafting>,
}

impl AppState {
    /// Returns and clears the sessions recovered at startup.
    pub fn take_recovered(&self) -> Vec<TrackingSession> {
        std::mem::take(
            &mut *self
                .recovered
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        )
    }
}
