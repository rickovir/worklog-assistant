//! Tracker configuration and its defaults.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Timing parameters of the tracking engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackerConfig {
    /// How often the foreground window and input state are sampled.
    pub poll_interval: Duration,
    /// Inactivity after which time is classified as idle.
    pub idle_threshold: Duration,
    /// How often the open segment's end time and the session heartbeat are persisted.
    pub checkpoint_interval: Duration,
}

impl TrackerConfig {
    /// Default polling interval: 2 seconds.
    pub const DEFAULT_POLL_INTERVAL: Duration = Duration::from_secs(2);
    /// Default idle threshold: 5 minutes.
    pub const DEFAULT_IDLE_THRESHOLD: Duration = Duration::from_secs(5 * 60);
    /// Default checkpoint interval: 30 seconds.
    pub const DEFAULT_CHECKPOINT_INTERVAL: Duration = Duration::from_secs(30);
    /// Lower bound for the gap threshold, so short scheduler hiccups are not treated as sleep.
    pub const MIN_GAP_THRESHOLD: Duration = Duration::from_secs(10);

    /// Time between two observations above which the machine is assumed to have been
    /// suspended (sleep, hibernate) or the clock jumped: `max(3 × poll_interval, 10 s)`.
    #[must_use]
    pub fn gap_threshold(&self) -> Duration {
        (self.poll_interval * 3).max(Self::MIN_GAP_THRESHOLD)
    }

    /// Checks that the values are usable together.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError`] when an interval is zero or the idle threshold is not
    /// longer than the polling interval.
    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.poll_interval.is_zero() {
            return Err(ConfigError::ZeroPollInterval);
        }
        if self.checkpoint_interval.is_zero() {
            return Err(ConfigError::ZeroCheckpointInterval);
        }
        if self.idle_threshold <= self.poll_interval {
            return Err(ConfigError::IdleThresholdTooShort);
        }
        Ok(())
    }
}

impl Default for TrackerConfig {
    fn default() -> Self {
        Self {
            poll_interval: Self::DEFAULT_POLL_INTERVAL,
            idle_threshold: Self::DEFAULT_IDLE_THRESHOLD,
            checkpoint_interval: Self::DEFAULT_CHECKPOINT_INTERVAL,
        }
    }
}

/// Invalid [`TrackerConfig`].
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ConfigError {
    /// `poll_interval` is zero.
    #[error("poll interval must be greater than zero")]
    ZeroPollInterval,
    /// `checkpoint_interval` is zero.
    #[error("checkpoint interval must be greater than zero")]
    ZeroCheckpointInterval,
    /// `idle_threshold` is not longer than `poll_interval`.
    #[error("idle threshold must be longer than the poll interval")]
    IdleThresholdTooShort,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_the_specification() {
        let config = TrackerConfig::default();
        assert_eq!(config.poll_interval, Duration::from_secs(2));
        assert_eq!(config.idle_threshold, Duration::from_secs(300));
        assert_eq!(config.checkpoint_interval, Duration::from_secs(30));
        assert_eq!(config.validate(), Ok(()));
    }

    #[test]
    fn gap_threshold_is_at_least_ten_seconds() {
        assert_eq!(
            TrackerConfig::default().gap_threshold(),
            Duration::from_secs(10)
        );
        let slow = TrackerConfig {
            poll_interval: Duration::from_secs(5),
            ..TrackerConfig::default()
        };
        assert_eq!(slow.gap_threshold(), Duration::from_secs(15));
    }

    #[test]
    fn validate_rejects_idle_threshold_not_longer_than_poll() {
        let config = TrackerConfig {
            idle_threshold: Duration::from_secs(2),
            ..TrackerConfig::default()
        };
        assert_eq!(config.validate(), Err(ConfigError::IdleThresholdTooShort));
    }

    #[test]
    fn validate_rejects_zero_poll_interval() {
        let config = TrackerConfig {
            poll_interval: Duration::ZERO,
            ..TrackerConfig::default()
        };
        assert_eq!(config.validate(), Err(ConfigError::ZeroPollInterval));
    }
}
