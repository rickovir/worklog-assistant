//! The tracking state machine.
//!
//! Semantics (ADR-0005):
//! - Consecutive observations with equal privacy-filtered details extend one activity;
//!   polls never become rows of their own.
//! - Inactivity: once `now − last_input ≥ idle_threshold`, the activity ends at
//!   `last_input` and an `inactivity` idle period starts there. It never starts before
//!   the open segment or before the end of the last gap.
//! - Lock: a locked workstation is an idle period with reason `locked`, starting at the
//!   first observation that sees the lock. Lock wins over inactivity.
//! - Gaps: if two observations are further apart than the gap threshold (sleep,
//!   hibernate) or the clock went backwards, the open segment ends at the last
//!   observation before the gap. The gap itself is never recorded.
//! - Returning from inactivity: the idle period ends, and the activity starts, at the
//!   first new input.
//! - The open segment's end and the session heartbeat are checkpointed every
//!   `checkpoint_interval`; transitions are written immediately.

use chrono::{DateTime, TimeDelta, Utc};
use serde::Serialize;
use thiserror::Error;
use worklog_core::{
    ActivityDetails, ActivityStore, ForegroundWindow, IdleReason, NewSegment, OpenSegment,
    PrivacyPolicy, SegmentUpdate, SessionStatus, StoreError, TrackerConfig, TrackingSession,
};

/// One sample of OS state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Observation {
    /// When the sample was taken (UTC).
    pub at: DateTime<Utc>,
    /// Foreground window, if any and readable.
    pub foreground: Option<ForegroundWindow>,
    /// Time of the last user input, if readable.
    pub last_input_at: Option<DateTime<Utc>>,
    /// Whether the workstation is locked.
    pub locked: bool,
}

/// Engine failure.
#[derive(Debug, Error)]
pub enum EngineError {
    /// `start` while a session is running.
    #[error("tracking is already running")]
    AlreadyRunning,
    /// `observe` or `stop` while no session is running.
    #[error("tracking is not running")]
    NotRunning,
    /// The session is no longer active in the database (e.g. another instance recovered
    /// it). The engine has stopped.
    #[error("the tracking session is no longer active")]
    SessionLost,
    /// Persistence failed; in-memory state is kept and the write is retried later.
    #[error(transparent)]
    Store(#[from] StoreError),
}

/// The segment currently being extended, as shown to the UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CurrentSegment {
    /// An activity.
    #[serde(rename_all = "camelCase")]
    Activity {
        /// Start (UTC).
        started_at: DateTime<Utc>,
        /// Privacy-filtered details.
        details: ActivityDetails,
    },
    /// An idle period.
    #[serde(rename_all = "camelCase")]
    Idle {
        /// Start (UTC).
        started_at: DateTime<Utc>,
        /// Why it is idle.
        reason: IdleReason,
    },
}

/// Snapshot of the engine for the UI.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackerStatus {
    /// The running session, if any.
    pub session: Option<TrackingSession>,
    /// The open segment, if any.
    pub current: Option<CurrentSegment>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Kind {
    Activity(ActivityDetails),
    Idle(IdleReason),
}

#[derive(Debug, Clone)]
struct Current {
    segment: OpenSegment,
    kind: Kind,
    started_at: DateTime<Utc>,
}

#[derive(Debug)]
struct Running {
    session: TrackingSession,
    current: Option<Current>,
    /// A segment closed by a gap whose final end is not yet persisted.
    pending_close: Option<(OpenSegment, DateTime<Utc>)>,
    last_observed_at: DateTime<Utc>,
    /// Earliest time a new segment may start: session start or end of the last gap.
    floor: DateTime<Utc>,
    last_checkpoint_at: DateTime<Utc>,
    /// Last privacy-policy reload; independent of checkpoints so frequent window
    /// switches cannot postpone it.
    last_policy_reload_at: DateTime<Utc>,
}

/// Deterministic tracking state machine over an [`ActivityStore`].
#[derive(Debug)]
pub struct Engine<S> {
    store: S,
    config: TrackerConfig,
    policy: PrivacyPolicy,
    running: Option<Running>,
}

fn delta(d: std::time::Duration) -> TimeDelta {
    TimeDelta::from_std(d).unwrap_or(TimeDelta::MAX)
}

impl<S: ActivityStore> Engine<S> {
    /// Creates a stopped engine.
    pub fn new(store: S, config: TrackerConfig) -> Self {
        Self {
            store,
            config,
            policy: PrivacyPolicy::default(),
            running: None,
        }
    }

    /// The underlying store.
    pub fn store(&self) -> &S {
        &self.store
    }

    /// Mutable access to the underlying store.
    pub fn store_mut(&mut self) -> &mut S {
        &mut self.store
    }

    /// Whether a session is running.
    #[must_use]
    pub fn is_running(&self) -> bool {
        self.running.is_some()
    }

    /// Snapshot for the UI.
    #[must_use]
    pub fn status(&self) -> TrackerStatus {
        let Some(r) = &self.running else {
            return TrackerStatus::default();
        };
        TrackerStatus {
            session: Some(r.session.clone()),
            current: r.current.as_ref().map(|c| match &c.kind {
                Kind::Activity(details) => CurrentSegment::Activity {
                    started_at: c.started_at,
                    details: details.clone(),
                },
                Kind::Idle(reason) => CurrentSegment::Idle {
                    started_at: c.started_at,
                    reason: *reason,
                },
            }),
        }
    }

    /// Starts a session at `at`. This is the only way tracking begins.
    ///
    /// # Errors
    ///
    /// [`EngineError::AlreadyRunning`], or [`EngineError::Store`] (including
    /// [`StoreError::ActiveSessionExists`] when another process is tracking).
    pub fn start(&mut self, at: DateTime<Utc>) -> Result<TrackingSession, EngineError> {
        if self.running.is_some() {
            return Err(EngineError::AlreadyRunning);
        }
        self.policy = self.store.privacy_policy()?;
        let session = self.store.start_session(at)?;
        self.running = Some(Running {
            session: session.clone(),
            current: None,
            pending_close: None,
            last_observed_at: at,
            floor: at,
            last_checkpoint_at: at,
            last_policy_reload_at: at,
        });
        Ok(session)
    }

    /// Ends the session as [`SessionStatus::Stopped`] (explicit user stop).
    ///
    /// # Errors
    ///
    /// See [`Engine::finish`].
    pub fn stop(&mut self, at: DateTime<Utc>) -> Result<TrackingSession, EngineError> {
        self.finish(at, SessionStatus::Stopped)
    }

    /// Ends the session with `status`. If `at` is past the gap threshold since the last
    /// observation (or before it), the session ends at the last observation instead.
    ///
    /// # Errors
    ///
    /// [`EngineError::NotRunning`], [`EngineError::SessionLost`], or
    /// [`EngineError::Store`]; on a store error the session keeps running.
    pub fn finish(
        &mut self,
        at: DateTime<Utc>,
        status: SessionStatus,
    ) -> Result<TrackingSession, EngineError> {
        let r = self.running.as_ref().ok_or(EngineError::NotRunning)?;
        let elapsed = at.signed_duration_since(r.last_observed_at);
        let end = if elapsed < TimeDelta::zero() || elapsed > delta(self.config.gap_threshold()) {
            r.last_observed_at
        } else {
            at
        };
        let close = r
            .current
            .as_ref()
            .map(|c| (c.segment, end.max(c.started_at)))
            .or(r.pending_close);
        let id = r.session.id;
        match self.store.finish_session(id, end, status, close) {
            Ok(()) => {}
            Err(StoreError::NotFound {
                entity: "active session",
                ..
            }) => {
                self.running = None;
                return Err(EngineError::SessionLost);
            }
            Err(err) => return Err(err.into()),
        }
        let r = self.running.take().ok_or(EngineError::NotRunning)?;
        Ok(TrackingSession {
            ended_at: Some(end.max(r.session.started_at)),
            status,
            ..r.session
        })
    }

    /// Processes one observation. Returns `true` when the open segment changed (so the
    /// UI should refresh).
    ///
    /// # Errors
    ///
    /// [`EngineError::NotRunning`], [`EngineError::SessionLost`] (engine stops), or
    /// [`EngineError::Store`] (state kept; the change is retried on a later tick).
    pub fn observe(&mut self, obs: &Observation) -> Result<bool, EngineError> {
        let gap_threshold = delta(self.config.gap_threshold());
        let idle_threshold = delta(self.config.idle_threshold);
        let checkpoint_interval = delta(self.config.checkpoint_interval);

        let r = self.running.as_mut().ok_or(EngineError::NotRunning)?;
        let at = obs.at;
        let mut changed = false;

        // 1. Gap: close the open segment at the last reliable observation.
        let elapsed = at.signed_duration_since(r.last_observed_at);
        if elapsed < TimeDelta::zero() {
            // Clock went backwards: close what is open at the last observation and drop
            // samples until the clock passes that time again, so segments never overlap.
            // The pending close is persisted with the next successful write.
            tracing::warn!(
                jump_ms = elapsed.num_milliseconds(),
                "clock went backwards; pausing until it catches up"
            );
            if let Some(current) = r.current.take() {
                r.pending_close = Some((current.segment, r.last_observed_at));
                changed = true;
            }
            r.floor = r.last_observed_at;
            return Ok(changed);
        }
        if elapsed > gap_threshold {
            tracing::info!(
                gap_ms = elapsed.num_milliseconds(),
                "observation gap; closing open segment"
            );
            if let Some(current) = r.current.take() {
                r.pending_close = Some((current.segment, r.last_observed_at));
                changed = true;
            }
            r.floor = at;
        }
        r.last_observed_at = at;

        // 2. Reload the privacy policy once per checkpoint interval.
        let checkpoint_due = at.signed_duration_since(r.last_checkpoint_at) >= checkpoint_interval;
        if at.signed_duration_since(r.last_policy_reload_at) >= checkpoint_interval {
            r.last_policy_reload_at = at;
            match self.store.privacy_policy() {
                Ok(policy) => self.policy = policy,
                Err(err) => tracing::warn!(error = %err, "could not reload privacy policy"),
            }
        }
        let r = self.running.as_mut().ok_or(EngineError::NotRunning)?;

        // 3. Classify.
        let desired: Option<(Kind, DateTime<Utc>)> = if obs.locked {
            Some((Kind::Idle(IdleReason::Locked), at))
        } else if let Some(last_input) = obs.last_input_at
            && at.signed_duration_since(last_input) >= idle_threshold
        {
            let start = match &r.current {
                // Still inactive after unlocking: the lock period stays intact and
                // inactivity starts when the lock ended.
                Some(Current {
                    kind: Kind::Idle(IdleReason::Locked),
                    ..
                }) => at,
                _ => last_input.max(r.floor),
            };
            Some((Kind::Idle(IdleReason::Inactivity), start))
        } else if let Some(window) = &obs.foreground {
            let start = match (&r.current, obs.last_input_at) {
                // Back from inactivity: the activity starts at the first new input.
                (
                    Some(Current {
                        kind: Kind::Idle(IdleReason::Inactivity),
                        started_at,
                        ..
                    }),
                    Some(input),
                ) if input > *started_at && input <= at => input,
                _ => at,
            };
            Some((Kind::Activity(self.policy.sanitize(window)), start))
        } else {
            None // No foreground window: keep extending whatever is open.
        };

        // 4. Plan the write.
        let mut update = SegmentUpdate {
            session_id: r.session.id,
            heartbeat_at: at,
            extend: r.pending_close,
            discard: None,
            open: None,
        };
        let mut opening: Option<(Kind, DateTime<Utc>)> = None;
        match (&r.current, desired) {
            (Some(current), Some((kind, start))) if current.kind != kind => {
                let boundary = start.clamp(current.started_at, at);
                match current.segment {
                    // An activity that shrank to zero length is removed rather than kept.
                    OpenSegment::Activity(id) if boundary == current.started_at => {
                        update.discard = Some(id);
                    }
                    segment => update.extend = Some((segment, boundary)),
                }
                update.open = Some((to_new_segment(&kind), boundary));
                opening = Some((kind, boundary));
            }
            (None, Some((kind, start))) => {
                let start = start.clamp(r.floor, at);
                update.open = Some((to_new_segment(&kind), start));
                opening = Some((kind, start));
            }
            (Some(current), _) if checkpoint_due => update.extend = Some((current.segment, at)),
            _ => {}
        }

        let needs_write = update.open.is_some()
            || update.discard.is_some()
            || update.extend.is_some()
            || checkpoint_due;
        if !needs_write {
            return Ok(changed);
        }

        // 5. Write; commit in-memory state only on success.
        match self.store.apply_update(&update) {
            Ok(opened) => {
                let r = self.running.as_mut().ok_or(EngineError::NotRunning)?;
                if let (Some(segment), Some((kind, started_at))) = (opened, opening) {
                    r.current = Some(Current {
                        segment,
                        kind,
                        started_at,
                    });
                    changed = true;
                }
                r.pending_close = None;
                r.last_checkpoint_at = at;
                Ok(changed)
            }
            Err(StoreError::NotFound {
                entity: "active session",
                ..
            }) => {
                self.running = None;
                Err(EngineError::SessionLost)
            }
            Err(err) => Err(err.into()),
        }
    }
}

fn to_new_segment(kind: &Kind) -> NewSegment {
    match kind {
        Kind::Activity(details) => NewSegment::Activity(details.clone()),
        Kind::Idle(reason) => NewSegment::Idle(*reason),
    }
}
