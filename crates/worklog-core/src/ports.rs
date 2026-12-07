//! Ports: the traits the tracker uses to reach the clock, the OS and the database.
//! Implementations live in `worklog-windows-monitor` and `worklog-storage`; tests use fakes.

use chrono::{DateTime, Utc};

use crate::error::{SourceError, StoreError};
use crate::foreground::ForegroundWindow;
use crate::ids::{ActivityId, IdlePeriodId, SessionId};
use crate::model::{ActivityDetails, IdleReason, SessionStatus, TrackingSession};
use crate::privacy::PrivacyPolicy;

/// Source of the current UTC time.
pub trait Clock: Send {
    /// Current time in UTC.
    fn now(&self) -> DateTime<Utc>;
}

/// [`Clock`] backed by the system clock.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }
}

/// Reads the current foreground window.
pub trait ForegroundSource: Send {
    /// The foreground window, or `None` when there is none (e.g. desktop focused,
    /// secure desktop, or a transition between windows).
    ///
    /// # Errors
    ///
    /// [`SourceError`] when the OS call fails.
    fn foreground_window(&mut self) -> Result<Option<ForegroundWindow>, SourceError>;
}

/// Reads user-input timing and the workstation lock state. Never reads input content.
pub trait InputStateSource: Send {
    /// Time of the last keyboard or mouse input in this session, converted to UTC
    /// relative to `now`.
    ///
    /// # Errors
    ///
    /// [`SourceError`] when the OS call fails.
    fn last_input_at(&mut self, now: DateTime<Utc>) -> Result<DateTime<Utc>, SourceError>;

    /// Whether the interactive session is locked.
    ///
    /// # Errors
    ///
    /// [`SourceError`] when the OS call fails.
    fn is_session_locked(&mut self) -> Result<bool, SourceError>;
}

/// The segment (activity or idle period) currently being extended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenSegment {
    /// An activity row.
    Activity(ActivityId),
    /// An idle-period row.
    Idle(IdlePeriodId),
}

/// A segment to create.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NewSegment {
    /// New activity with these (already privacy-filtered) details.
    Activity(ActivityDetails),
    /// New idle period with this reason.
    Idle(IdleReason),
}

/// One atomic change to a running session, applied in a single short transaction.
///
/// Order of application: `extend`, `discard`, `open`, then the heartbeat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SegmentUpdate {
    /// Session being updated.
    pub session_id: SessionId,
    /// New `last_heartbeat_at` of the session.
    pub heartbeat_at: DateTime<Utc>,
    /// Set `ended_at` of an existing segment (checkpoint or close).
    pub extend: Option<(OpenSegment, DateTime<Utc>)>,
    /// Delete an activity that shrank to zero length.
    pub discard: Option<ActivityId>,
    /// Create a segment starting (and, initially, ending) at the given time.
    pub open: Option<(NewSegment, DateTime<Utc>)>,
}

/// Persistence operations the tracker needs. Each call is one short transaction.
pub trait ActivityStore: Send {
    /// Creates an active session. Fails with [`StoreError::ActiveSessionExists`] if any
    /// process already has an active session.
    ///
    /// # Errors
    ///
    /// [`StoreError`] on conflict or backend failure.
    fn start_session(&mut self, at: DateTime<Utc>) -> Result<TrackingSession, StoreError>;

    /// Applies a [`SegmentUpdate`] and returns the id of the segment it opened, if any.
    ///
    /// # Errors
    ///
    /// [`StoreError`] on backend failure.
    fn apply_update(&mut self, update: &SegmentUpdate) -> Result<Option<OpenSegment>, StoreError>;

    /// Ends a session with `status`, optionally setting the final end of its open segment,
    /// in one transaction.
    ///
    /// # Errors
    ///
    /// [`StoreError`] on backend failure.
    fn finish_session(
        &mut self,
        session_id: SessionId,
        ended_at: DateTime<Utc>,
        status: SessionStatus,
        close: Option<(OpenSegment, DateTime<Utc>)>,
    ) -> Result<(), StoreError>;

    /// Loads the current privacy policy (global title mode and enabled rules).
    ///
    /// # Errors
    ///
    /// [`StoreError`] on backend failure.
    fn privacy_policy(&mut self) -> Result<PrivacyPolicy, StoreError>;

    /// Marks every active session whose heartbeat is older than `stale_before` as
    /// interrupted, ending it at its last heartbeat. Returns the recovered sessions.
    ///
    /// # Errors
    ///
    /// [`StoreError`] on backend failure.
    fn recover_interrupted_sessions(
        &mut self,
        stale_before: DateTime<Utc>,
    ) -> Result<Vec<TrackingSession>, StoreError>;
}
