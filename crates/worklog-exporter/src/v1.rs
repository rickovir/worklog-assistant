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
//!
//! Version 1.1 (ADR-0019) adds your approved entries: [`ExportDocument::projects`],
//! [`RangeSummary::entries`] and [`Day::entries`]. They are `None` in a 1.0 document and
//! are then not serialized at all, so 1.0 output is unchanged.
//!
//! Version 1.2 (Stage 12) adds your development activity: [`PrivacyInfo::development_activity`],
//! [`ExportDocument::repositories`], [`Day::activity`] and [`Entry::activity_ids`]. They
//! are `None` in 1.0 and 1.1 documents, so those outputs are unchanged. An event says
//! **what** you did, never how long: no field of it is a duration.

use std::collections::BTreeMap;

use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};

use crate::timestamp;

/// Value of [`ExportDocument::schema`].
pub const SCHEMA_ID: &str = "worklog-assistant/activity-export";
/// Value of [`ExportDocument::schema_version`] for a document without entries.
pub const SCHEMA_VERSION: &str = "1.0";
/// Value of [`ExportDocument::schema_version`] for a document with entries (ADR-0019).
pub const SCHEMA_VERSION_1_1: &str = "1.1";
/// Value of [`ExportDocument::schema_version`] for a document with entries and your
/// development activity (Stage 12).
pub const SCHEMA_VERSION_1_2: &str = "1.2";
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
    /// (1.1) Projects used by an exported entry, in id order. (1.2) Also those used by
    /// an activity event or repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projects: Option<Vec<Project>>,
    /// (1.2) Repositories used by an activity event, in id order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repositories: Option<Vec<Repository>>,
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
    /// (1.2) What the file says about your development activity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub development_activity: Option<DevelopmentActivityDetail>,
}

/// (1.2) What the file says about your development activity. Open enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DevelopmentActivityDetail {
    /// Your events with titles, branches, numbers and short SHAs ([`Day::activity`]).
    Details,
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
    /// (1.1) Totals of your entries: the sums of the days.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entries: Option<EntriesSummary>,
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
    /// (1.2) Your development events whose time falls in the day, in time order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<Vec<ActivityEvent>>,
    /// (1.1) Your approved entries of the day.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entries: Option<DayEntries>,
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

/// (1.1) A project used by an exported entry. Nothing else about it is exported.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    /// Project id (stable within one database).
    pub id: i64,
    /// Name as you wrote it.
    pub name: String,
    /// Archived: kept for existing entries, no longer offered for new ones.
    pub archived: bool,
}

/// (1.1) Totals of your entries for a day or the range.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EntriesSummary {
    /// Approved entries.
    pub approved_count: u32,
    /// Observed activity time in approved entries.
    pub observed_active_ms: i64,
    /// Observed idle time you allocated in approved entries.
    pub observed_idle_ms: i64,
    /// Time you added that was not observed. Never part of any observed total.
    pub unobserved_ms: i64,
    /// Entries still in draft: the review is not finished.
    pub draft_count: u32,
    /// Approved entries with at least one change since you decided.
    pub changed_count: u32,
}

impl EntriesSummary {
    /// Adds `other` to `self`.
    pub fn add(&mut self, other: &Self) {
        self.approved_count += other.approved_count;
        self.observed_active_ms += other.observed_active_ms;
        self.observed_idle_ms += other.observed_idle_ms;
        self.unobserved_ms += other.unobserved_ms;
        self.draft_count += other.draft_count;
        self.changed_count += other.changed_count;
    }
}

/// (1.1) Your entries of one day.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DayEntries {
    /// Totals of the day.
    pub summary: EntriesSummary,
    /// Approved entries whose local date is this day, in start order.
    pub approved: Vec<Entry>,
}

/// (1.1) One approved entry: a decision of yours about what time was for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    /// Entry id (stable within one database; never reused).
    pub id: i64,
    /// Observed time or time you added.
    pub kind: EntryKind,
    /// How the entry was made.
    pub origin: EntryOrigin,
    /// A [`Project::id`], or `null` for a category-only entry.
    pub project_id: Option<i64>,
    /// Category, or `null`. `unclassified` means "reviewed, purpose not recorded".
    pub category: Option<Category>,
    /// Your note.
    pub note: Option<String>,
    /// When you approved it.
    #[serde(with = "timestamp")]
    pub approved_at: DateTime<Utc>,
    /// Observed activity time: the sum of the `activity` ranges.
    pub observed_active_ms: i64,
    /// Observed idle time: the sum of the `idle` ranges.
    pub observed_idle_ms: i64,
    /// Time you added: the sum of the `unobserved` ranges.
    pub unobserved_ms: i64,
    /// The time it covers, in time order.
    pub ranges: Vec<EntryRange>,
    /// Your linked events, counted per kind code (`unknown` when the kind can no longer
    /// be read). Only kinds present.
    pub evidence: BTreeMap<String, u32>,
    /// (1.2) The [`ActivityEvent::id`]s of the linked events that are in the file, in
    /// id order. A linked event outside the exported days is counted in `evidence` only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity_ids: Option<Vec<String>>,
    /// (1.2) The ticket keys of those events, in order of first appearance, each once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticket_keys: Option<Vec<String>>,
    /// What changed since you decided, each code once.
    pub changes: Vec<ChangeCode>,
}

/// (1.1) Whether an entry covers observed time or time you added. Open enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
    /// Ranges of recorded activity and idle time.
    Observed,
    /// Time you added that was not observed.
    Unobserved,
}

/// (1.1) How an entry was made. Open enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryOrigin {
    /// Accepted from a suggestion as it was.
    Suggestion,
    /// From a suggestion, then edited.
    SuggestionEdited,
    /// Made by you from chosen time ranges.
    Manual,
    /// Time you added that was not observed.
    UnobservedManual,
}

/// (1.1) Category of an entry. Open enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    /// Development.
    Development,
    /// Meetings and discussions.
    MeetingDiscussion,
    /// Research and documentation.
    ResearchDocumentation,
    /// Reviews and testing.
    ReviewTesting,
    /// Planning and coordination.
    PlanningCoordination,
    /// Other work.
    OtherWork,
    /// Reviewed, purpose not recorded.
    Unclassified,
}

/// (1.1) What a range of an entry is. Open enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RangeType {
    /// Recorded activity.
    Activity,
    /// Recorded idle time.
    Idle,
    /// Time you added that was not observed.
    Unobserved,
}

/// (1.1) A time range of an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryRange {
    /// What the range is.
    #[serde(rename = "type")]
    pub range_type: RangeType,
    /// Owning session; `null` for unobserved time and for a row no longer stored.
    pub session_id: Option<i64>,
    /// Start.
    #[serde(with = "timestamp")]
    pub start: DateTime<Utc>,
    /// End.
    #[serde(with = "timestamp")]
    pub end: DateTime<Utc>,
    /// Length.
    pub duration_ms: i64,
}

/// (1.1) A change since you decided, as the Day review reports it. Open enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChangeCode {
    /// A row it covers no longer exists.
    SliceMissing,
    /// A row it covers no longer contains its range.
    SliceOutsideRow,
    /// The window now points at another project (or none).
    ProjectChanged,
    /// Your rules now give another category.
    CategoryChanged,
    /// A linked event is no longer among your events of the day.
    EvidenceMissing,
    /// A linked event was not returned by the latest sync.
    EvidenceNotSeenUpstream,
    /// Your events could not be read when exporting.
    EvidenceUnavailable,
}

/// (1.2) A repository one of your events happened in. Its host, URL and any folder on
/// your computer are never exported.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Repository {
    /// File-local id (`r1`, `r2`, ...): not stable across exports.
    pub id: String,
    /// The provider hosting it; `null` when unknown or for a clone without remotes.
    pub provider: Option<RepositoryProvider>,
    /// Path on the provider (`group/project`, `owner/repo`), lowercase; `null` for a
    /// clone without remotes.
    pub path: Option<String>,
    /// The [`Project::id`] it is linked to, or `null`.
    pub project_id: Option<i64>,
}

/// (1.2) Provider hosting a repository. Open enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepositoryProvider {
    /// GitHub.
    Github,
    /// GitLab.
    Gitlab,
}

/// (1.2) Something you did in GitHub, GitLab or local Git. It says what you did and when,
/// never how long: time comes only from entries and the timeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityEvent {
    /// File-local id (`e1`, `e2`, ...): not stable across exports.
    pub id: String,
    /// Evidence kind code, as in [`Entry::evidence`] (`commit`, `pull_request`, ...).
    pub kind: String,
    /// A [`Repository::id`], or `null` when not known.
    pub repository_id: Option<String>,
    /// When it happened: author time (commit), creation (pull/merge request, comment),
    /// submission (review), approval or request time.
    #[serde(with = "timestamp")]
    pub occurred_at: DateTime<Utc>,
    /// What you did.
    pub action: ActivityAction,
    /// Number of the pull/merge request it is or belongs to; `null` for commits or when
    /// the request is not stored.
    pub number: Option<u64>,
    /// Commit subject, or the title of the pull/merge request it is or belongs to.
    pub title: Option<String>,
    /// Current state of that pull/merge request (`open`, `closed`, `merged`, `locked`).
    pub state: Option<String>,
    /// Source branch of that pull/merge request.
    pub source_branch: Option<String>,
    /// Target branch of that pull/merge request.
    pub target_branch: Option<String>,
    /// First 7 characters of a commit's SHA; `null` otherwise.
    pub short_sha: Option<String>,
    /// Lines a commit added, when known.
    pub lines_added: Option<u64>,
    /// Lines a commit removed, when known.
    pub lines_removed: Option<u64>,
    /// Jira-style ticket keys (`PROJ-881`) in `title` and `sourceBranch`, in order of
    /// first appearance, each once. Only what the text says: nothing checks the ticket.
    pub ticket_keys: Vec<String>,
    /// The [`Project::id`] it resolves to, or `null`.
    pub project_id: Option<i64>,
    /// [`Entry::id`]s of the approved entries in the file it is linked to, ascending;
    /// empty when no approved entry covers it.
    pub entry_ids: Vec<i64>,
}

/// (1.2) What you did in an [`ActivityEvent`]. Open enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityAction {
    /// You authored a commit.
    Committed,
    /// You opened a pull or merge request.
    Opened,
    /// You submitted a review (commented, requested changes, or dismissed).
    Reviewed,
    /// You approved: an approving GitHub review or a GitLab approval.
    Approved,
    /// You withdrew a GitLab approval.
    Unapproved,
    /// You commented on a pull or merge request.
    Commented,
    /// You asked someone to review (who is never exported).
    ReviewRequested,
    /// You removed a review request.
    ReviewRequestRemoved,
}
