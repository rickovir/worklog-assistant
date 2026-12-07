//! Background polling thread around an [`Engine`].
//!
//! The thread sleeps until a command arrives while no session is running; it samples
//! the OS sources only between an explicit start and stop. On shutdown (application
//! exit) a running session is finished as `interrupted`; it is never resumed later.

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use thiserror::Error;
use worklog_core::{
    ActivityStore, Clock, ForegroundSource, InputStateSource, SessionStatus, StoreError,
    TrackingSession,
};

use crate::engine::{Engine, EngineError, Observation, TrackerStatus};
use crate::recovery::recover_interrupted_sessions;

/// Notification from the tracker thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrackerEvent {
    /// The session or its open segment changed.
    StatusChanged(TrackerStatus),
    /// The session is no longer active in the database; tracking stopped.
    SessionLost,
    /// A non-fatal error; tracking continues.
    Error(String),
}

/// Failure of a tracker command.
#[derive(Debug, Error)]
pub enum TrackerError {
    /// The engine rejected the command or persistence failed.
    #[error(transparent)]
    Engine(#[from] EngineError),
    /// The tracker thread is no longer running.
    #[error("tracker thread is not running")]
    ThreadGone,
}

type Reply = Sender<Result<TrackingSession, TrackerError>>;

enum Command {
    Start(Reply),
    Stop(Reply),
    Shutdown,
}

/// Spawns tracker threads.
#[derive(Debug)]
pub struct Tracker;

impl Tracker {
    /// Spawns the tracker thread. No session is started: tracking begins only with
    /// [`TrackerHandle::start`].
    pub fn spawn<S, F, I, C, L>(
        engine: Engine<S>,
        poll_interval: Duration,
        foreground: F,
        input: I,
        clock: C,
        listener: L,
    ) -> TrackerHandle
    where
        S: ActivityStore + 'static,
        F: ForegroundSource + 'static,
        I: InputStateSource + 'static,
        C: Clock + 'static,
        L: Fn(TrackerEvent) + Send + 'static,
    {
        let (commands, receiver) = mpsc::channel();
        let status = Arc::new(Mutex::new(TrackerStatus::default()));
        let worker = Worker {
            engine,
            poll_interval,
            foreground,
            input,
            clock,
            listener,
            status: Arc::clone(&status),
        };
        let thread = thread::Builder::new()
            .name("worklog-tracker".into())
            .spawn(move || worker.run(&receiver))
            .ok();
        if thread.is_none() {
            tracing::error!("could not spawn tracker thread");
        }
        TrackerHandle {
            commands,
            thread: Mutex::new(thread),
            status,
        }
    }
}

/// Handle to the tracker thread. It is `Send + Sync`, so it can live in shared app
/// state. Dropping it shuts the thread down.
#[derive(Debug)]
pub struct TrackerHandle {
    commands: Sender<Command>,
    thread: Mutex<Option<JoinHandle<()>>>,
    status: Arc<Mutex<TrackerStatus>>,
}

impl TrackerHandle {
    /// Explicitly starts a tracking session. Blocks until the session is persisted.
    ///
    /// # Errors
    ///
    /// [`TrackerError::Engine`] (already running, another process tracking, storage
    /// failure) or [`TrackerError::ThreadGone`].
    pub fn start(&self) -> Result<TrackingSession, TrackerError> {
        self.request(Command::Start)
    }

    /// Explicitly stops the running session.
    ///
    /// # Errors
    ///
    /// [`TrackerError::Engine`] (not running, storage failure) or
    /// [`TrackerError::ThreadGone`].
    pub fn stop(&self) -> Result<TrackingSession, TrackerError> {
        self.request(Command::Stop)
    }

    /// Latest status snapshot.
    #[must_use]
    pub fn status(&self) -> TrackerStatus {
        self.status
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Stops the thread, finishing a running session as `interrupted`. Blocks until the
    /// thread has exited; later calls return immediately.
    pub fn shutdown(&self) {
        // A send error means the thread already exited; joining below still applies.
        let _ = self.commands.send(Command::Shutdown);
        let thread = self
            .thread
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(thread) = thread
            && thread.join().is_err()
        {
            tracing::error!("tracker thread panicked");
        }
    }

    fn request(&self, make: fn(Reply) -> Command) -> Result<TrackingSession, TrackerError> {
        let (reply, response) = mpsc::channel();
        self.commands
            .send(make(reply))
            .map_err(|_| TrackerError::ThreadGone)?;
        response.recv().map_err(|_| TrackerError::ThreadGone)?
    }
}

impl Drop for TrackerHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct Worker<S, F, I, C, L> {
    engine: Engine<S>,
    poll_interval: Duration,
    foreground: F,
    input: I,
    clock: C,
    listener: L,
    status: Arc<Mutex<TrackerStatus>>,
}

impl<S, F, I, C, L> Worker<S, F, I, C, L>
where
    S: ActivityStore,
    F: ForegroundSource,
    I: InputStateSource,
    C: Clock,
    L: Fn(TrackerEvent),
{
    fn run(mut self, commands: &Receiver<Command>) {
        let idle_wait = Duration::from_secs(3600);
        let mut next_tick = Instant::now();
        loop {
            let timeout = if self.engine.is_running() {
                next_tick.saturating_duration_since(Instant::now())
            } else {
                idle_wait
            };
            match commands.recv_timeout(timeout) {
                Ok(Command::Start(reply)) => {
                    let result = self.start();
                    if result.is_ok() {
                        next_tick = Instant::now() + self.poll_interval;
                    }
                    // The caller may have given up waiting; nothing else to do then.
                    let _ = reply.send(result);
                }
                Ok(Command::Stop(reply)) => {
                    let result = self
                        .engine
                        .stop(self.clock.now())
                        .map_err(TrackerError::from);
                    self.publish();
                    let _ = reply.send(result);
                }
                Ok(Command::Shutdown) | Err(RecvTimeoutError::Disconnected) => {
                    self.shutdown();
                    return;
                }
                Err(RecvTimeoutError::Timeout) => {
                    if self.engine.is_running() {
                        self.tick();
                        next_tick += self.poll_interval;
                        let now = Instant::now();
                        if next_tick <= now {
                            next_tick = now + self.poll_interval;
                        }
                    }
                }
            }
        }
    }

    fn start(&mut self) -> Result<TrackingSession, TrackerError> {
        let now = self.clock.now();
        // An abandoned session from a crash must not block the new one.
        recover_interrupted_sessions(self.engine.store_mut(), now).map_err(EngineError::from)?;
        let session = self.engine.start(now)?;
        self.tick();
        self.publish();
        Ok(session)
    }

    fn shutdown(&mut self) {
        if self.engine.is_running() {
            match self
                .engine
                .finish(self.clock.now(), SessionStatus::Interrupted)
            {
                Ok(session) => {
                    tracing::info!(session_id = %session.id, "session interrupted by shutdown")
                }
                Err(err) => tracing::error!(error = %err, "could not finish session on shutdown"),
            }
            self.publish();
        }
    }

    fn tick(&mut self) {
        let observation = self.sample();
        match self.engine.observe(&observation) {
            Ok(true) => self.publish(),
            Ok(false) => {}
            Err(EngineError::SessionLost) => {
                tracing::error!("session no longer active; tracking stopped");
                self.publish();
                (self.listener)(TrackerEvent::SessionLost);
            }
            Err(EngineError::Store(StoreError::Busy)) => {
                tracing::warn!("database busy; will retry on the next tick");
                (self.listener)(TrackerEvent::Error("database busy; retrying".into()));
            }
            Err(err) => {
                tracing::error!(error = %err, "tracking tick failed");
                (self.listener)(TrackerEvent::Error(err.to_string()));
            }
        }
    }

    fn sample(&mut self) -> Observation {
        let at = self.clock.now();
        let foreground = self.foreground.foreground_window().unwrap_or_else(|err| {
            tracing::debug!(error = %err, "foreground window unavailable");
            None
        });
        let last_input_at = self
            .input
            .last_input_at(at)
            .inspect_err(|err| tracing::debug!(error = %err, "last input time unavailable"))
            .ok();
        let locked = self.input.is_session_locked().unwrap_or_else(|err| {
            tracing::debug!(error = %err, "lock state unavailable");
            false
        });
        Observation {
            at,
            foreground,
            last_input_at,
            locked,
        }
    }

    fn publish(&self) {
        let status = self.engine.status();
        *self.status.lock().unwrap_or_else(PoisonError::into_inner) = status.clone();
        (self.listener)(TrackerEvent::StatusChanged(status));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handle_can_be_shared_across_threads() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<TrackerHandle>();
    }
}
