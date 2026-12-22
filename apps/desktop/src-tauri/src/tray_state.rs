//! What the tray shows for a tracker status (ADR-0023). Pure: no Tauri types.
//!
//! The tray can be read by anyone who sees the screen, so nothing here uses the open
//! segment: no application name and no window title, not even filtered ones.

use chrono::{DateTime, TimeZone, Utc};
use worklog_tracker::TrackerStatus;

/// Application name in the tooltip, the menu and the messages.
pub const APP_NAME: &str = "Worklog Assistant";

/// Whether tracking runs, and since when.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayState {
    /// No session is running.
    Stopped,
    /// A session is running, also while you are idle.
    Tracking {
        /// When you started it.
        since: DateTime<Utc>,
    },
}

impl From<&TrackerStatus> for TrayState {
    fn from(status: &TrackerStatus) -> Self {
        status
            .session
            .as_ref()
            .map_or(Self::Stopped, |session| Self::Tracking {
                since: session.started_at,
            })
    }
}

impl TrayState {
    /// Whether a session is running; selects the icon and what the menu item does.
    pub const fn is_tracking(self) -> bool {
        matches!(self, Self::Tracking { .. })
    }

    /// The information line at the top of the menu, with the time in `tz`.
    pub fn status_line<Tz: TimeZone>(self, tz: &Tz) -> String {
        match self {
            Self::Stopped => "Not tracking".to_owned(),
            Self::Tracking { since } => format!("Tracking since {}", clock_time(since, tz)),
        }
    }

    /// The tooltip of the icon, with the time in `tz`.
    pub fn tooltip<Tz: TimeZone>(self, tz: &Tz) -> String {
        match self {
            Self::Stopped => format!("{APP_NAME} – not tracking"),
            Self::Tracking { since } => {
                format!("{APP_NAME} – tracking since {}", clock_time(since, tz))
            }
        }
    }

    /// The label of the menu item that starts or stops tracking.
    pub const fn toggle_label(self) -> &'static str {
        match self {
            Self::Stopped => "Start tracking",
            Self::Tracking { .. } => "Stop tracking",
        }
    }

    /// The message shown once, after the window was hidden for the first time.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "used from Stage 14.3 on (ADR-0023)")
    )]
    pub fn first_hide_message(self) -> String {
        let recording = match self {
            Self::Stopped => "is still running. It is not recording.",
            Self::Tracking { .. } => "is still running and still recording.",
        };
        format!(
            "{APP_NAME} {recording}\n\nClick its icon near the clock to open it. If you do not \
             see the icon, look under the ^ arrow; you can drag it to the taskbar.\n\nTo end \
             the app, right-click the icon and choose Quit."
        )
    }
}

fn clock_time<Tz: TimeZone>(at: DateTime<Utc>, tz: &Tz) -> String {
    at.with_timezone(tz)
        .naive_local()
        .format("%H:%M")
        .to_string()
}

#[cfg(test)]
mod tests {
    use chrono::{FixedOffset, TimeDelta};
    use worklog_core::{
        ActivityDetails, IdleReason, SessionId, SessionStatus, TitleState, TrackingSession,
    };
    use worklog_tracker::CurrentSegment;

    use super::*;

    fn started() -> DateTime<Utc> {
        "2026-01-05T02:02:59Z".parse().unwrap()
    }

    fn jakarta() -> FixedOffset {
        FixedOffset::east_opt(7 * 3600).unwrap()
    }

    fn tracking(current: Option<CurrentSegment>) -> TrackerStatus {
        TrackerStatus {
            session: Some(TrackingSession {
                id: SessionId(7),
                started_at: started(),
                ended_at: None,
                last_heartbeat_at: started() + TimeDelta::minutes(5),
                status: SessionStatus::Active,
            }),
            current,
        }
    }

    #[test]
    fn stopped() {
        let state = TrayState::from(&TrackerStatus::default());
        assert_eq!(state, TrayState::Stopped);
        assert!(!state.is_tracking());
        assert_eq!(state.status_line(&jakarta()), "Not tracking");
        assert_eq!(
            state.tooltip(&jakarta()),
            "Worklog Assistant – not tracking"
        );
        assert_eq!(state.toggle_label(), "Start tracking");
        assert!(state.first_hide_message().contains("It is not recording."));
    }

    #[test]
    fn tracking_shows_the_local_start_time() {
        let state = TrayState::from(&tracking(None));
        assert!(state.is_tracking());
        assert_eq!(state.status_line(&jakarta()), "Tracking since 09:02");
        assert_eq!(
            state.tooltip(&jakarta()),
            "Worklog Assistant – tracking since 09:02"
        );
        assert_eq!(state.toggle_label(), "Stop tracking");
        assert!(state.first_hide_message().contains("still recording"));
    }

    #[test]
    fn idle_is_still_tracking() {
        let idle = CurrentSegment::Idle {
            started_at: started() + TimeDelta::hours(1),
            reason: IdleReason::Inactivity,
        };
        assert_eq!(
            TrayState::from(&tracking(Some(idle))),
            TrayState::Tracking { since: started() }
        );
    }

    #[test]
    fn application_and_title_never_appear() {
        let state = TrayState::from(&tracking(Some(CurrentSegment::Activity {
            started_at: started(),
            details: ActivityDetails {
                pid: Some(4242),
                process_name: Some("secret-app.exe".to_owned()),
                executable_path: Some(r"C:\secret-app.exe".to_owned()),
                window_title: Some("secret title".to_owned()),
                title_state: TitleState::Full,
            },
        })));
        let shown = [
            state.status_line(&jakarta()),
            state.tooltip(&jakarta()),
            state.toggle_label().to_owned(),
            state.first_hide_message(),
        ]
        .concat();
        assert!(!shown.contains("secret"), "{shown}");
        assert!(!shown.contains("4242"), "{shown}");
    }

    #[test]
    fn tooltip_fits_the_windows_limit() {
        // Windows keeps 127 UTF-16 units of a tray tooltip.
        let tooltip = TrayState::from(&tracking(None)).tooltip(&jakarta());
        assert!(tooltip.encode_utf16().count() <= 127);
    }
}
