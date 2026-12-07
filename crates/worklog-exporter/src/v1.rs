//! Version 1 of the export contract (`schemaVersion` "1.x").
//!
//! These types are the file format. They are deliberately separate from the domain types
//! in `worklog-core`, so a domain refactor cannot change the format by accident. Rules
//! (ADR-0007):
//! - Within major version 1, fields are never removed, renamed, retyped or given a new
//!   meaning. Minor versions only add optional fields or values of open enums
//!   ([`TimelineEntry`] `type`, [`IdleReason`], [`AppKind`]).
//! - Every instant is UTC, RFC 3339 with exactly three fractional digits and `Z`.
//! - Every duration is an integer number of milliseconds in a field ending in `Ms`.
//! - No process ids and no executable paths. Excluded activities carry no identity.

use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};

use crate::timestamp;

/// Value of [`ExportDocument::schema`].
pub const SCHEMA_ID: &str = "worklog-assistant/activity-export";
/// Value of [`ExportDocument::schema_version`] written by this crate.
pub const SCHEMA_VERSION: &str = "1.0";
/// Value of [`Generator::name`].
pub const GENERATOR_NAME: &str = "Worklog Assistant";

/// The whole export file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportDocument {
    /// Always [`SCHEMA_ID`].
    pub schema: String,
    /// `"MAJOR.MINOR"`; [`SCHEMA_VERSION`] for files written by this crate.
    pub schema_version: String,
    /// When the export was built.
    #[serde(with = "timestamp")]
    pub generated_at: DateTime<Utc>,
    /// Application that wrote the file.
    pub generator: Generator,
    /// Requested dates and the UTC window they cover.
    pub range: ExportRange,
    /// Privacy settings applied to the data.
    pub privacy: PrivacyInfo,
    /// Totals for the whole range.
    pub summary: RangeSummary,
    /// Sessions overlapping the range, unclipped, in start order.
    pub sessions: Vec<Session>,
    /// One entry per local date in the range, including days without activity.
    pub days: Vec<Day>,
}

/// Application that wrote the file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Generator {
    /// Always [`GENERATOR_NAME`].
    pub name: String,
    /// Application version.
    pub version: String,
}

/// The exported local dates (inclusive) and their UTC window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportRange {
    /// First local date, `YYYY-MM-DD`.
    pub start_date: NaiveDate,
    /// Last local date (inclusive), `YYYY-MM-DD`.
    pub end_date: NaiveDate,
    /// Start of the first day.
    #[serde(with = "timestamp")]
    pub start: DateTime<Utc>,
    /// End of the last day (exclusive).
    #[serde(with = "timestamp")]
    pub end: DateTime<Utc>,
    /// Time zone the local dates refer to.
    pub time_zone: TimeZoneInfo,
}

/// The time zone local dates refer to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimeZoneInfo {
    /// IANA name such as `Europe/Berlin`, or `null` when unknown. Per-day UTC offsets
    /// are always present.
    pub name: Option<String>,
    /// Where the zone came from.
    pub source: TimeZoneSource,
}

/// Where the time zone came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimeZoneSource {
    /// The operating system's current time zone.
    Os,
}

/// Privacy settings applied to the exported data. Rule patterns are never exported.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrivacyInfo {
    /// When the settings were applied (equals `generatedAt`).
    #[serde(with = "timestamp")]
    pub applied_at: DateTime<Utc>,
    /// Global window-title mode.
    pub title_mode: TitleMode,
    /// Number of enabled rules per action.
    pub enabled_rules: RuleCounts,
}

/// Global window-title mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TitleMode {
    /// Titles are kept unless a rule redacts or excludes them.
    Full,
    /// No titles are kept.
    Redacted,
}

/// Number of enabled privacy rules per action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleCounts {
    /// Rules that exclude matching activity entirely.
    pub exclude: u32,
    /// Rules that remove the window title.
    pub redact_title: u32,
}

/// Totals for the whole range, in milliseconds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RangeSummary {
    /// Number of local dates in the range.
    pub day_count: u32,
    /// Active plus idle time.
    pub tracked_ms: i64,
    /// Time in activities, including excluded ones.
    pub active_ms: i64,
    /// Time in idle periods.
    pub idle_ms: i64,
    /// Idle time without input.
    pub inactivity_ms: i64,
    /// Idle time with the workstation locked.
    pub locked_ms: i64,
    /// Time inside sessions that was not recorded (sleep, hibernate).
    pub unrecorded_ms: i64,
    /// Distinct sessions overlapping the range.
    pub session_count: u32,
    /// Distinct interrupted sessions overlapping the range.
    pub interrupted_session_count: u32,
}

/// A tracking session as stored, not clipped to the range.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    /// Session id (stable within one database).
    pub id: i64,
    /// Lifecycle state.
    pub status: SessionStatus,
    /// When tracking was started.
    #[serde(with = "timestamp")]
    pub started_at: DateTime<Utc>,
    /// When the session ended; `null` while it is still running.
    #[serde(with = "timestamp::option")]
    pub ended_at: Option<DateTime<Utc>>,
    /// Last persisted checkpoint; recorded data does not extend past it.
    #[serde(with = "timestamp")]
    pub recorded_until: DateTime<Utc>,
}

/// Lifecycle state of a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionStatus {
    /// Still running when the export was made.
    Active,
    /// Stopped by the user.
    Stopped,
    /// The app exited or crashed without Stop; never resumed.
    Interrupted,
}

/// One local calendar day.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Day {
    /// Local date, `YYYY-MM-DD`.
    pub date: NaiveDate,
    /// First instant of the day.
    #[serde(with = "timestamp")]
    pub start: DateTime<Utc>,
    /// First instant of the next day.
    #[serde(with = "timestamp")]
    pub end: DateTime<Utc>,
    /// UTC offset at the start of the day, e.g. `+07:00`.
    pub utc_offset_at_start: String,
    /// UTC offset at the end of the day (differs on daylight-saving days).
    pub utc_offset_at_end: String,
    /// Totals for the day.
    pub summary: DaySummary,
    /// The part of each session inside the day.
    pub sessions: Vec<DaySession>,
    /// Active time per application, most used first.
    pub applications: Vec<Application>,
    /// Recorded segments of the day in time order.
    pub timeline: Vec<TimelineEntry>,
}

/// Totals for one day, in milliseconds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaySummary {
    /// Active plus idle time.
    pub tracked_ms: i64,
    /// Time in activities, including excluded ones.
    pub active_ms: i64,
    /// Time in idle periods.
    pub idle_ms: i64,
    /// Idle time without input.
    pub inactivity_ms: i64,
    /// Idle time with the workstation locked.
    pub locked_ms: i64,
    /// Time inside sessions that was not recorded (sleep, hibernate).
    pub unrecorded_ms: i64,
    /// Sessions overlapping the day.
    pub session_count: u32,
    /// Interrupted sessions overlapping the day.
    pub interrupted_session_count: u32,
}

/// The part of a session inside one day.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaySession {
    /// Id of the [`Session`].
    pub session_id: i64,
    /// Start within the day.
    #[serde(with = "timestamp")]
    pub start: DateTime<Utc>,
    /// End within the day.
    #[serde(with = "timestamp")]
    pub end: DateTime<Utc>,
    /// The session began on an earlier day.
    pub starts_before_day: bool,
    /// The session continues into the next day.
    pub ends_after_day: bool,
    /// Active time of the session within the day.
    pub active_ms: i64,
    /// Idle time of the session within the day.
    pub idle_ms: i64,
}

/// What an application row or an activity's app stands for. Open enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppKind {
    /// A named application.
    Application,
    /// Hidden by an exclude rule; no identity is exported.
    Excluded,
    /// The process could not be identified.
    Unknown,
}

/// Active time in one application during a day.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Application {
    /// What the row stands for.
    pub kind: AppKind,
    /// Grouping key: lower-case process name, or `excluded` / `unknown`.
    pub key: String,
    /// Most used spelling of the process name; `null` unless `kind` is `application`.
    pub process_name: Option<String>,
    /// Active time.
    pub active_ms: i64,
    /// Number of activity records.
    pub activity_count: u32,
}

/// One recorded segment, clipped to its day. Open enum: consumers skip unknown `type`s.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TimelineEntry {
    /// Time with an application in the foreground.
    #[serde(rename_all = "camelCase")]
    Activity {
        /// Owning session.
        session_id: i64,
        /// Start.
        #[serde(with = "timestamp")]
        start: DateTime<Utc>,
        /// End.
        #[serde(with = "timestamp")]
        end: DateTime<Utc>,
        /// Length.
        duration_ms: i64,
        /// The application, as far as privacy settings allow.
        app: App,
    },
    /// Idle time.
    #[serde(rename_all = "camelCase")]
    Idle {
        /// Owning session.
        session_id: i64,
        /// Why it is idle.
        reason: IdleReason,
        /// Start.
        #[serde(with = "timestamp")]
        start: DateTime<Utc>,
        /// End.
        #[serde(with = "timestamp")]
        end: DateTime<Utc>,
        /// Length.
        duration_ms: i64,
    },
    /// Time inside a session where nothing was recorded (sleep, hibernate).
    #[serde(rename_all = "camelCase")]
    Unrecorded {
        /// Owning session.
        session_id: i64,
        /// Start.
        #[serde(with = "timestamp")]
        start: DateTime<Utc>,
        /// End.
        #[serde(with = "timestamp")]
        end: DateTime<Utc>,
        /// Length.
        duration_ms: i64,
    },
}

impl TimelineEntry {
    /// Start of the entry.
    #[must_use]
    pub const fn start(&self) -> DateTime<Utc> {
        match self {
            Self::Activity { start, .. }
            | Self::Idle { start, .. }
            | Self::Unrecorded { start, .. } => *start,
        }
    }

    /// Owning session.
    #[must_use]
    pub const fn session_id(&self) -> i64 {
        match self {
            Self::Activity { session_id, .. }
            | Self::Idle { session_id, .. }
            | Self::Unrecorded { session_id, .. } => *session_id,
        }
    }
}

/// Why time is idle. Open enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IdleReason {
    /// No keyboard or mouse input.
    Inactivity,
    /// The workstation was locked.
    Locked,
}

/// The foreground application of an activity, after privacy filtering.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct App {
    /// What the app stands for.
    pub kind: AppKind,
    /// Process (executable file) name; `null` when excluded or unknown.
    pub process_name: Option<String>,
    /// How much of the title was kept.
    pub title_state: TitleState,
    /// Window title; non-null only when `titleState` is `full`.
    pub window_title: Option<String>,
}

/// How much of the window title was kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TitleState {
    /// The title is included.
    Full,
    /// Removed by the title setting or a redact rule.
    Redacted,
    /// The activity is excluded; nothing but its time is kept.
    Excluded,
    /// The window had no readable title.
    Unavailable,
}
