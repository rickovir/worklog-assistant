//! Persisted domain entities: tracking sessions, activities and idle periods.
//!
//! Activities and idle periods are separate entities (and tables). Within one session
//! they never overlap.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::ids::{ActivityId, IdlePeriodId, SessionId};

/// Declares a fieldless enum with a stable lowercase text form used in SQLite and JSON.
macro_rules! text_enum {
    ($(#[$meta:meta])* $name:ident { $($(#[$vmeta:meta])* $variant:ident => $text:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, ::serde::Serialize, ::serde::Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum $name {
            $($(#[$vmeta])* $variant),+
        }

        impl $name {
            /// Stable text form, as stored in the database.
            #[must_use]
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $text),+
                }
            }
        }

        impl ::std::fmt::Display for $name {
            fn fmt(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl ::std::str::FromStr for $name {
            type Err = $crate::model::UnknownVariant;

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                match s {
                    $($text => Ok(Self::$variant),)+
                    other => Err($crate::model::UnknownVariant {
                        type_name: stringify!($name),
                        value: other.to_owned(),
                    }),
                }
            }
        }
    };
}
pub(crate) use text_enum;

/// A stored text value did not match any variant of the target enum.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown {type_name} value {value:?}")]
pub struct UnknownVariant {
    /// Target enum name.
    pub type_name: &'static str,
    /// The unrecognised text.
    pub value: String,
}

text_enum!(
    /// Lifecycle state of a tracking session.
    SessionStatus {
        /// Tracking is running.
        Active => "active",
        /// Stopped explicitly by the user.
        Stopped => "stopped",
        /// The app exited without stopping; closed by recovery and never resumed.
        Interrupted => "interrupted",
    }
);

text_enum!(
    /// How much of the window title was kept for an activity.
    TitleState {
        /// Full title stored.
        Full => "full",
        /// Title removed by the global title mode or a `redact_title` rule.
        Redacted => "redacted",
        /// Process, path and title removed by an `exclude` rule; only the time is kept.
        Excluded => "excluded",
        /// The window had no readable title.
        Unavailable => "unavailable",
    }
);

text_enum!(
    /// Why a span of time was classified as idle.
    IdleReason {
        /// No keyboard or mouse input for at least the idle threshold.
        Inactivity => "inactivity",
        /// The workstation was locked.
        Locked => "locked",
    }
);

/// An explicitly started tracking session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackingSession {
    /// Row id.
    pub id: SessionId,
    /// When the user started tracking.
    pub started_at: DateTime<Utc>,
    /// When the session ended; `None` while active.
    pub ended_at: Option<DateTime<Utc>>,
    /// Last reliable observation persisted for this session.
    pub last_heartbeat_at: DateTime<Utc>,
    /// Lifecycle state.
    pub status: SessionStatus,
}

/// The privacy-filtered description of what was in the foreground. This is exactly what
/// gets persisted; consecutive observations with equal details extend one activity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityDetails {
    /// Process id; `None` when excluded.
    pub pid: Option<u32>,
    /// Executable file name, when known and not excluded.
    pub process_name: Option<String>,
    /// Executable path, when known and not excluded.
    pub executable_path: Option<String>,
    /// Window title, only when `title_state` is [`TitleState::Full`].
    pub window_title: Option<String>,
    /// How much of the title was kept.
    pub title_state: TitleState,
}

/// A contiguous span with the same foreground application and window title.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Activity {
    /// Row id.
    pub id: ActivityId,
    /// Owning session.
    pub session_id: SessionId,
    /// Start of the span (UTC).
    pub started_at: DateTime<Utc>,
    /// End of the span (UTC). For the open activity of a running session this is the
    /// last checkpoint.
    pub ended_at: DateTime<Utc>,
    /// What was in the foreground.
    #[serde(flatten)]
    pub details: ActivityDetails,
}

/// A span classified as idle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IdlePeriod {
    /// Row id.
    pub id: IdlePeriodId,
    /// Owning session.
    pub session_id: SessionId,
    /// Start of the span (UTC).
    pub started_at: DateTime<Utc>,
    /// End of the span (UTC).
    pub ended_at: DateTime<Utc>,
    /// Why it is idle.
    pub reason: IdleReason,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_enums_round_trip_through_their_stored_form() {
        for status in [
            SessionStatus::Active,
            SessionStatus::Stopped,
            SessionStatus::Interrupted,
        ] {
            assert_eq!(status.as_str().parse::<SessionStatus>(), Ok(status));
        }
        for state in [
            TitleState::Full,
            TitleState::Redacted,
            TitleState::Excluded,
            TitleState::Unavailable,
        ] {
            assert_eq!(state.as_str().parse::<TitleState>(), Ok(state));
        }
        for reason in [IdleReason::Inactivity, IdleReason::Locked] {
            assert_eq!(reason.as_str().parse::<IdleReason>(), Ok(reason));
        }
    }

    #[test]
    fn unknown_stored_text_is_an_error() {
        let err = "paused".parse::<SessionStatus>().unwrap_err();
        assert_eq!(err.type_name, "SessionStatus");
    }

    #[test]
    fn serde_uses_the_same_text_as_the_database() {
        assert_eq!(
            serde_json::to_string(&IdleReason::Locked).unwrap(),
            "\"locked\""
        );
        assert_eq!(
            serde_json::to_string(&TitleState::Unavailable).unwrap(),
            "\"unavailable\""
        );
    }

    #[test]
    fn activity_serializes_flat_camel_case_for_the_frontend() {
        let at = DateTime::from_timestamp_millis(1_700_000_000_000).unwrap();
        let activity = Activity {
            id: ActivityId(1),
            session_id: SessionId(2),
            started_at: at,
            ended_at: at,
            details: ActivityDetails {
                pid: Some(42),
                process_name: Some("Code.exe".into()),
                executable_path: None,
                window_title: Some("main.rs".into()),
                title_state: TitleState::Full,
            },
        };
        let json = serde_json::to_value(&activity).unwrap();
        assert_eq!(json["sessionId"], 2);
        assert_eq!(json["processName"], "Code.exe");
        assert_eq!(json["titleState"], "full");
        let back: Activity = serde_json::from_value(json).unwrap();
        assert_eq!(back, activity);
    }
}
