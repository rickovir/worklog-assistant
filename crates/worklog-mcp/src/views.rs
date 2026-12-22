//! Tool responses (proposal §4, §5 and §13): what Claude receives as structured content,
//! with a JSON Schema for each (`schemars`).
//!
//! Parts taken unchanged from the export contract (an `Entry`, a timeline item, an
//! activity event, …) keep the export's field names and meanings; their schema is
//! published as `docs/schema/activity-export-v1.md` and here is left open
//! (`serde_json::Value`), because the contract types do not derive `JsonSchema`.
//!
//! Instants are export timestamps (`2026-12-07T02:00:00.000Z`), durations integer
//! milliseconds in fields ending in `Ms`, as in the export.

use chrono::NaiveDate;
use schemars::JsonSchema;
use serde::Serialize;
use worklog_exporter::v1;

use crate::query::{Detail, GroupBy};

/// The dates a response covers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RangeView {
    /// First local date.
    pub start_date: NaiveDate,
    /// Last local date (inclusive).
    pub end_date: NaiveDate,
    /// IANA name of the OS time zone the dates refer to, when known.
    pub time_zone: Option<String>,
}

/// Where a day stands in your Day review.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ReviewState {
    /// Nothing tracked and nothing decided.
    NoActivity,
    /// Time was tracked but there are no entries: do not invent work for it, ask.
    NotReviewed,
    /// Drafts remain: the review is unfinished.
    InProgress,
    /// Approved entries and no drafts.
    Reviewed,
}

/// Your entries of a day or the range, as the export counts them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EntriesSummary {
    /// Approved entries.
    pub approved_count: u32,
    /// Observed activity time in approved entries.
    pub observed_active_ms: i64,
    /// Observed idle time in approved entries.
    pub observed_idle_ms: i64,
    /// Time you added that was **not observed**; never part of an observed total.
    pub unobserved_ms: i64,
    /// Entries still in draft (not returned): the review is unfinished.
    pub draft_count: u32,
    /// Approved entries with at least one change since you decided.
    pub changed_count: u32,
}

impl From<v1::EntriesSummary> for EntriesSummary {
    fn from(s: v1::EntriesSummary) -> Self {
        Self {
            approved_count: s.approved_count,
            observed_active_ms: s.observed_active_ms,
            observed_idle_ms: s.observed_idle_ms,
            unobserved_ms: s.unobserved_ms,
            draft_count: s.draft_count,
            changed_count: s.changed_count,
        }
    }
}

/// Sums of approved entries. Observed and unobserved time stay **separate**.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EntryTotals {
    /// Approved entries.
    pub approved_count: u32,
    /// Observed activity time.
    pub observed_active_ms: i64,
    /// Observed idle time.
    pub observed_idle_ms: i64,
    /// Time you added that was not observed. Report it separately; never add it to
    /// observed time.
    pub unobserved_ms: i64,
}

impl EntryTotals {
    /// Adds one entry.
    pub fn add(&mut self, entry: &v1::Entry) {
        self.approved_count += 1;
        self.observed_active_ms += entry.observed_active_ms;
        self.observed_idle_ms += entry.observed_idle_ms;
        self.unobserved_ms += entry.unobserved_ms;
    }
}

// ----- get_status ------------------------------------------------------------------------

/// `get_status`: what the server is, what it can read and what it exposes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    /// Version of worklog-mcp.
    pub server_version: String,
    /// Export schema version every response is built from: `1.1`, or `1.2` with
    /// development activity.
    pub export_schema_version: String,
    /// The database.
    pub database: DatabaseStatus,
    /// The OS time zone, read now. Tools take local dates in this zone.
    pub time_zone: TimeZoneStatus,
    /// Today's local date, to resolve "yesterday" or "last week".
    pub today: NaiveDate,
    /// The current instant.
    pub now: String,
    /// What the server lets you see.
    pub exposure: ExposureView,
    /// Limits of the tools.
    pub limits: Limits,
    /// Where returned data goes.
    pub data_use: String,
}

/// State of the database.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DatabaseStatus {
    /// Whether tools can read it.
    pub state: DatabaseStateView,
    /// Schema version found, when it could be read.
    pub schema_version: Option<i64>,
    /// Schema version this server reads.
    pub expected_schema_version: i64,
    /// What to do, unless `state` is `ready`.
    pub message: Option<String>,
}

/// Whether tools can read the database.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum DatabaseStateView {
    /// Readable.
    Ready,
    /// No database at the configured path.
    Missing,
    /// Claude Desktop shows the server a private copy, not the app's database: not read.
    Redirected,
    /// The app is newer than this server: update worklog-mcp.
    ServerOutdated,
    /// The database is older than this server: start the updated app once.
    DatabaseOutdated,
    /// Locked; try again.
    Busy,
    /// Present but unreadable.
    Unreadable,
}

/// The OS time zone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TimeZoneStatus {
    /// IANA name, when known.
    pub name: Option<String>,
    /// Current UTC offset, `±HH:MM`.
    pub utc_offset: String,
}

/// What the server exposes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExposureView {
    /// Window titles: as the app's title setting and rules allow (`appSetting`), or
    /// none (`excluded`, `--exclude-window-titles`).
    pub window_titles: WindowTitles,
    /// Your notes on approved entries.
    pub notes: bool,
    /// Your development activity (commits, pull/merge requests, reviews, comments).
    pub development_activity: bool,
}

/// Window-title exposure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum WindowTitles {
    /// As the app's title setting and privacy rules allow, the same as the JSON export.
    AppSetting,
    /// Never (`--exclude-window-titles`).
    Excluded,
}

/// Limits of the tools.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Limits {
    /// Most local dates per call.
    pub max_range_days: u32,
    /// Most bytes of JSON per response; larger results are cut with a `truncated` marker.
    pub response_budget_bytes: u32,
    /// Most timeline items per `get_day` page.
    pub timeline_page_items: u32,
}

// ----- list_days -------------------------------------------------------------------------

/// `list_days`: one row per date.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DaysView {
    /// The dates.
    pub range: RangeView,
    /// `1.1`, or `1.2` with development activity.
    pub export_schema_version: String,
    /// One row per date, in order, including dates without activity.
    pub days: Vec<DayRow>,
}

/// One date in `list_days`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DayRow {
    /// Local date.
    pub date: NaiveDate,
    /// Active plus idle time.
    pub tracked_ms: i64,
    /// Time in activities.
    pub active_ms: i64,
    /// Idle time (away or locked); not work.
    pub idle_ms: i64,
    /// Time inside sessions with nothing recorded (sleep); not work, not tracked.
    pub unrecorded_ms: i64,
    /// Sessions overlapping the date.
    pub session_count: u32,
    /// Your entries of the date.
    pub entries: EntriesSummary,
    /// Where the date stands in your review.
    pub review_state: ReviewState,
    /// (With development activity) your events on the date.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event_count: Option<u32>,
}

// ----- get_entries -----------------------------------------------------------------------

/// `get_entries`: your approved entries, grouped, with totals and warnings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EntriesView {
    /// The dates.
    pub range: RangeView,
    /// `1.1`, or `1.2` with development activity.
    pub export_schema_version: String,
    /// How `groups` are formed.
    pub group_by: GroupBy,
    /// Totals of the whole range (also when `truncated`).
    pub totals: EntryTotals,
    /// Groups in order, with totals of the whole range and the entries returned.
    pub groups: Vec<Group>,
    /// Projects the returned entries, events and repositories use.
    #[schemars(with = "Vec<serde_json::Value>")]
    pub projects: Vec<v1::Project>,
    /// (With development activity) repositories of the returned events.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<Vec<serde_json::Value>>")]
    pub repositories: Option<Vec<v1::Repository>>,
    /// (With development activity) your events of the returned dates, in time order.
    /// They say what you did, never how long.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<Vec<serde_json::Value>>")]
    pub activity: Option<Vec<v1::ActivityEvent>>,
    /// Things to say rather than paper over.
    pub warnings: Warnings,
    /// Present when entries of later dates were left out to stay within the budget.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub truncated: Option<Truncated>,
}

/// One group of entries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Group {
    /// What the group stands for.
    pub key: GroupKey,
    /// Totals of the group over the whole range.
    pub totals: EntryTotals,
    /// Its entries on the returned dates, in date and start order.
    pub entries: Vec<DatedEntry>,
}

/// The values a group shares. Only the fields of the `groupBy` are present; a present
/// `null` means "none" (no project, no category).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct GroupKey {
    /// Local date (`day`, `dayProject`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub date: Option<NaiveDate>,
    /// Project id (`project`, `dayProject`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_id: Option<Option<i64>>,
    /// Project name (`project`, `dayProject`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_name: Option<Option<String>>,
    /// Category (`category`).
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<Option<String>>")]
    pub category: Option<Option<v1::Category>>,
}

/// An approved entry with the date it belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DatedEntry {
    /// Local date the entry was decided under.
    pub date: NaiveDate,
    /// The export's `Entry`, unchanged (schema 1.1, plus `activityIds` and `ticketKeys`
    /// in 1.2).
    #[schemars(with = "serde_json::Value")]
    pub entry: v1::Entry,
}

/// Warnings of `get_entries`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Warnings {
    /// Dates with drafts: their review is unfinished.
    pub draft_days: Vec<DraftDay>,
    /// Approved entries with changes since you decided: worth a second look in the Day
    /// review.
    pub changed_entries: Vec<ChangedEntry>,
    /// Dates with tracked time and no entries: do not invent work for them.
    pub not_reviewed_dates: Vec<NaiveDate>,
    /// (With development activity) events of the returned dates that no approved entry
    /// covers (`entryIds: []`): "also did …, not in an approved entry".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uncovered_activity_ids: Option<Vec<String>>,
}

/// A date with drafts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DraftDay {
    /// Local date.
    pub date: NaiveDate,
    /// Drafts on it.
    pub draft_count: u32,
}

/// An approved entry that changed since you decided.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ChangedEntry {
    /// Local date.
    pub date: NaiveDate,
    /// Entry id.
    pub entry_id: i64,
    /// The change codes of the export.
    #[schemars(with = "Vec<String>")]
    pub changes: Vec<v1::ChangeCode>,
}

/// An explicit cut. Nothing is dropped silently.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Truncated {
    /// What was left out and how to get it.
    pub message: String,
    /// `get_entries`: call again from this date for the rest.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_start_date: Option<NaiveDate>,
    /// `get_day` timeline: pass this cursor for the next page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

// ----- get_day ---------------------------------------------------------------------------

/// `get_day`: one date. `summary` returns sessions, applications, entries (and your
/// events); `timeline` returns a page of the timeline instead.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DayView {
    /// Local date.
    pub date: NaiveDate,
    /// First instant of the date.
    pub start: String,
    /// First instant of the next date (23 or 25 hours later on daylight-saving days).
    pub end: String,
    /// UTC offset at the start.
    pub utc_offset_at_start: String,
    /// UTC offset at the end.
    pub utc_offset_at_end: String,
    /// IANA name of the OS time zone, when known.
    pub time_zone: Option<String>,
    /// `1.1`, or `1.2` with development activity.
    pub export_schema_version: String,
    /// Window titles in this response: `full` (as your rules allow) or `redacted` (none).
    #[schemars(with = "String")]
    pub title_mode: v1::TitleMode,
    /// What was returned.
    pub detail: Detail,
    /// Where the date stands in your review.
    pub review_state: ReviewState,
    /// The export's `DaySummary`.
    #[schemars(with = "serde_json::Value")]
    pub summary: v1::DaySummary,
    /// Your entries of the date.
    pub entries_summary: EntriesSummary,
    /// (`summary`) The parts of sessions inside the date.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<Vec<serde_json::Value>>")]
    pub sessions: Option<Vec<v1::DaySession>>,
    /// (`summary`) Active time per application, most used first.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<Vec<serde_json::Value>>")]
    pub applications: Option<Vec<v1::Application>>,
    /// (`summary`) Approved entries of the date, in start order.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<Vec<serde_json::Value>>")]
    pub entries: Option<Vec<v1::Entry>>,
    /// (`summary`) Projects those entries and events use.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<Vec<serde_json::Value>>")]
    pub projects: Option<Vec<v1::Project>>,
    /// (`summary`, with development activity) repositories of the events.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<Vec<serde_json::Value>>")]
    pub repositories: Option<Vec<v1::Repository>>,
    /// (`summary`, with development activity) your events of the date, in time order.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<Vec<serde_json::Value>>")]
    pub activity: Option<Vec<v1::ActivityEvent>>,
    /// (`timeline`) One page of the timeline.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeline: Option<TimelinePage>,
}

/// A page of a day's timeline: the exported items, cut, never merged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TimelinePage {
    /// Items in the day's timeline now.
    pub total_items: u32,
    /// Index of the first item of this page.
    pub start_index: u32,
    /// The export's timeline items, in time order.
    #[schemars(with = "Vec<serde_json::Value>")]
    pub items: Vec<v1::TimelineEntry>,
    /// Present when more items follow.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub truncated: Option<Truncated>,
    /// For example a cursor that no longer matched the day and restarted at the first
    /// item.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}
