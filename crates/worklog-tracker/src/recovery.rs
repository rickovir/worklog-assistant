//! Interrupted-session recovery.

use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use worklog_core::{ActivityStore, StoreError, TrackingSession};

/// A session whose heartbeat is older than this is considered abandoned. A live tracker
/// heartbeats every checkpoint interval (30 s), so three missed checkpoints mean no
/// process owns it any more.
pub const RECOVERY_STALE_AFTER: Duration = Duration::from_secs(90);

/// Marks abandoned active sessions as `interrupted`, ending them at their last heartbeat.
/// Called at application startup and before starting a new session. Sessions are never
/// resumed.
///
/// # Errors
///
/// [`StoreError`] on backend failure.
pub fn recover_interrupted_sessions<S: ActivityStore>(
    store: &mut S,
    now: DateTime<Utc>,
) -> Result<Vec<TrackingSession>, StoreError> {
    let stale_after = TimeDelta::from_std(RECOVERY_STALE_AFTER).unwrap_or(TimeDelta::MAX);
    let recovered = store.recover_interrupted_sessions(now - stale_after)?;
    for session in &recovered {
        tracing::warn!(session_id = %session.id, ended_at = %session.last_heartbeat_at, "recovered interrupted session");
    }
    Ok(recovered)
}
