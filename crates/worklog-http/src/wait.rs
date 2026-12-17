//! Time and waiting for rate limits and retries, shared by the provider connectors, so
//! tests never sleep.

use std::fmt;
use std::time::Duration;

use chrono::{DateTime, Utc};

/// Time and waiting.
pub trait Waiter: fmt::Debug {
    /// Now.
    fn now(&self) -> DateTime<Utc>;
    /// Blocks for `duration`.
    fn wait(&self, duration: Duration);
}

/// The real clock and `thread::sleep`.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemWaiter;

impl Waiter for SystemWaiter {
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }

    fn wait(&self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

/// How long a connector is willing to wait.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WaitPolicy {
    /// Longest single wait for a rate limit; a longer one fails as rate limited.
    pub max_single_wait: Duration,
    /// Total rate-limit waiting allowed for one client (one sync).
    pub max_total_wait: Duration,
    /// Retries after a 5xx or a dropped connection.
    pub server_retries: u32,
    /// First backoff after a 5xx; doubled each time.
    pub first_backoff: Duration,
}

impl Default for WaitPolicy {
    fn default() -> Self {
        Self {
            max_single_wait: Duration::from_secs(60),
            max_total_wait: Duration::from_secs(180),
            server_retries: 3,
            first_backoff: Duration::from_secs(1),
        }
    }
}
