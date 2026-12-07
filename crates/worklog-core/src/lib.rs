//! Shared domain model for Worklog Assistant.
//!
//! This crate has no knowledge of SQLite, Win32 or Tauri. It defines the types every
//! other crate speaks, the privacy policy applied before persistence and on read, and
//! the ports (traits) the tracker uses to reach the OS and the database.
#![forbid(unsafe_code)]

pub mod config;
pub mod error;
pub mod foreground;
pub mod ids;
pub mod model;
pub mod ports;
pub mod privacy;
pub mod reporting;

pub use config::{ConfigError, TrackerConfig};
pub use error::{SourceError, StoreError};
pub use foreground::{ForegroundWindow, ProcessInfo};
pub use ids::{ActivityId, IdlePeriodId, PrivacyRuleId, SessionId};
pub use model::{
    Activity, ActivityDetails, IdlePeriod, IdleReason, SessionStatus, TitleState, TrackingSession,
    UnknownVariant,
};
pub use ports::{
    ActivityStore, Clock, ForegroundSource, InputStateSource, NewSegment, OpenSegment,
    SegmentUpdate, SystemClock,
};
pub use privacy::{
    MatchKind, PrivacyAction, PrivacyPolicy, PrivacyRule, RuleError, TitleCaptureMode,
};
pub use reporting::{
    AppKind, AppUsage, DailyDashboard, DailySummary, DayRecords, DayWindow, LiveSegmentKind,
    LiveTail, ReportError, SessionTimeline, TimelineEntry, build_daily_dashboard, local_day_bounds,
};
