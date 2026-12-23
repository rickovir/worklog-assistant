//! From an export document to tool responses (proposal §4–§6, §13). Pure: no I/O, no
//! clock, no MCP SDK.
//!
//! Every response is built from an [`ExposedDocument`], which only [`expose`] makes: the
//! server's privacy flags are applied once, before any view sees the document, so no
//! view can forget them.
//!
//! Sizes are measured as compact JSON (`serde_json::to_vec`) against
//! [`RESPONSE_BUDGET_BYTES`]. Every cut is explicit (`truncated`).

use std::collections::{BTreeMap, BTreeSet};
use std::str::FromStr;

use chrono::{DateTime, NaiveDate, Offset, TimeZone, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use worklog_exporter::{DateRange, MAX_RANGE_DAYS, timestamp, v1};

use crate::SERVER_VERSION;
use crate::config::Exposure;
use crate::source::{DatabaseState, Source, SourceError};
use crate::views::{
    ChangedEntry, DatabaseStateView, DatabaseStatus, DatedEntry, DayRow, DayView, DaysView,
    DraftDay, EntriesView, EntryTotals, ExposureView, Group, GroupKey, Limits, RangeView,
    ReviewState, Status, TimeZoneStatus, TimelinePage, Truncated, Warnings, WindowTitles,
};

/// Most bytes of compact JSON in one response (about 12–16k tokens).
pub const RESPONSE_BUDGET_BYTES: usize = 48 * 1024;
/// Most timeline items in one `get_day` page, before the byte budget cuts further.
pub const TIMELINE_PAGE_ITEMS: usize = 400;

/// Bad tool arguments: an `invalid_params` protocol error in the server.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum QueryError {
    /// The message says what was wrong and what is expected.
    #[error("{0}")]
    InvalidParams(String),
}

fn invalid(message: impl Into<String>) -> QueryError {
    QueryError::InvalidParams(message.into())
}

/// How `get_entries` groups entries.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum GroupBy {
    /// One group with every entry.
    None,
    /// Per local date.
    Day,
    /// Per project (entries without a project together).
    Project,
    /// Per category.
    Category,
    /// Per date and project: the shape of a worklog.
    #[default]
    DayProject,
}

impl FromStr for GroupBy {
    type Err = QueryError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "none" => Ok(Self::None),
            "day" => Ok(Self::Day),
            "project" => Ok(Self::Project),
            "category" => Ok(Self::Category),
            "dayProject" => Ok(Self::DayProject),
            other => Err(invalid(format!(
                "unknown groupBy {other:?}; expected none, day, project, category or dayProject"
            ))),
        }
    }
}

/// What `get_day` returns.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum Detail {
    /// Summary, sessions, applications, entries (and your events).
    #[default]
    Summary,
    /// One page of the timeline.
    Timeline,
}

impl FromStr for Detail {
    type Err = QueryError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "summary" => Ok(Self::Summary),
            "timeline" => Ok(Self::Timeline),
            other => Err(invalid(format!(
                "unknown detail {other:?}; expected summary or timeline"
            ))),
        }
    }
}

/// Parses a local date `YYYY-MM-DD` (exactly that form). `field` names the argument.
///
/// # Errors
/// [`QueryError::InvalidParams`] for anything else.
pub fn parse_date(field: &str, text: &str) -> Result<NaiveDate, QueryError> {
    let bytes = text.as_bytes();
    let shaped = bytes.len() == 10
        && bytes.iter().enumerate().all(|(i, b)| match i {
            4 | 7 => *b == b'-',
            _ => b.is_ascii_digit(),
        });
    shaped
        .then(|| NaiveDate::parse_from_str(text, "%Y-%m-%d").ok())
        .flatten()
        .ok_or_else(|| {
            invalid(format!(
                "invalid {field} {text:?}; expected a date YYYY-MM-DD"
            ))
        })
}

/// Parses and validates `startDate`/`endDate`: start ≤ end, at most 31 dates.
///
/// # Errors
/// [`QueryError::InvalidParams`] with a readable message.
pub fn parse_range(start: &str, end: &str) -> Result<DateRange, QueryError> {
    let start = parse_date("startDate", start)?;
    let end = parse_date("endDate", end)?;
    DateRange::new(start, end).map_err(|err| invalid(err.to_string()))
}

// ----- exposure --------------------------------------------------------------------------

/// An export document with the server's privacy flags applied. Only [`expose`] makes one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExposedDocument {
    document: v1::ExportDocument,
    exposure: Exposure,
}

impl ExposedDocument {
    /// The document as it may be shown.
    #[must_use]
    pub const fn document(&self) -> &v1::ExportDocument {
        &self.document
    }

    /// The flags applied.
    #[must_use]
    pub const fn exposure(&self) -> Exposure {
        self.exposure
    }
}

/// Applies the server's flags to a document from [`Source::read`]:
/// - without window titles, every activity with `titleState: full` becomes `redacted`
///   with `windowTitle: null`, and `privacy.titleMode` becomes `redacted` (a valid 1.x
///   document: `redacted` already means "hidden by a privacy setting");
/// - without notes, every entry's `note` is `null`;
/// - without development activity, everything of schema 1.2 is removed and the document
///   is 1.1 again. [`Source`] does not even read events then; this is a second guard.
#[must_use]
pub fn expose(mut document: v1::ExportDocument, exposure: Exposure) -> ExposedDocument {
    if !exposure.window_titles {
        document.privacy.title_mode = v1::TitleMode::Redacted;
    }
    for day in &mut document.days {
        for item in &mut day.timeline {
            if let v1::TimelineEntry::Activity { app, .. } = item {
                if !exposure.window_titles && app.title_state == v1::TitleState::Full {
                    app.title_state = v1::TitleState::Redacted;
                }
                if app.title_state != v1::TitleState::Full {
                    app.window_title = None;
                }
            }
        }
        if !exposure.notes {
            for entry in day_entries_mut(day) {
                entry.note = None;
            }
        }
    }
    if !exposure.development_activity {
        strip_development_activity(&mut document);
    }
    ExposedDocument { document, exposure }
}

fn day_entries_mut(day: &mut v1::Day) -> impl Iterator<Item = &mut v1::Entry> {
    day.entries
        .as_mut()
        .map(|e| e.approved.iter_mut())
        .into_iter()
        .flatten()
}

fn strip_development_activity(document: &mut v1::ExportDocument) {
    document.privacy.development_activity = None;
    document.repositories = None;
    for day in &mut document.days {
        day.activity = None;
        for entry in day_entries_mut(day) {
            entry.activity_ids = None;
            entry.ticket_keys = None;
        }
    }
    if document.schema_version == v1::SCHEMA_VERSION_1_2 {
        document.schema_version = v1::SCHEMA_VERSION_1_1.to_owned();
    }
    // 1.1 lists only the projects entries use.
    let used: BTreeSet<i64> = document
        .days
        .iter()
        .flat_map(|d| entries(d).iter().filter_map(|e| e.project_id))
        .collect();
    if let Some(projects) = &mut document.projects {
        projects.retain(|p| used.contains(&p.id));
    }
}

// ----- shared helpers --------------------------------------------------------------------

fn entries(day: &v1::Day) -> &[v1::Entry] {
    day.entries.as_ref().map_or(&[], |e| e.approved.as_slice())
}

fn entries_summary(day: &v1::Day) -> v1::EntriesSummary {
    day.entries.as_ref().map(|e| e.summary).unwrap_or_default()
}

fn events(day: &v1::Day) -> &[v1::ActivityEvent] {
    day.activity.as_deref().unwrap_or(&[])
}

fn has_activity(document: &v1::ExportDocument) -> bool {
    document.repositories.is_some() || document.days.iter().any(|d| d.activity.is_some())
}

/// Where a date stands: drafts → `inProgress`; approved entries → `reviewed`; tracked
/// time without entries → `notReviewed`; otherwise `noActivity`.
fn review_state(day: &v1::Day) -> ReviewState {
    let entries = entries_summary(day);
    if entries.draft_count > 0 {
        ReviewState::InProgress
    } else if entries.approved_count > 0 {
        ReviewState::Reviewed
    } else if day.summary.tracked_ms > 0 {
        ReviewState::NotReviewed
    } else {
        ReviewState::NoActivity
    }
}

fn range_view(document: &v1::ExportDocument) -> RangeView {
    RangeView {
        start_date: document.range.start_date,
        end_date: document.range.end_date,
        time_zone: document.range.time_zone.name.clone(),
    }
}

/// Projects used by the given entries, events and repositories, in the document's order.
fn used_projects<'a>(
    document: &v1::ExportDocument,
    entries: impl IntoIterator<Item = &'a v1::Entry>,
    events: &[v1::ActivityEvent],
    repositories: &[v1::Repository],
) -> Vec<v1::Project> {
    let mut used: BTreeSet<i64> = entries.into_iter().filter_map(|e| e.project_id).collect();
    used.extend(events.iter().filter_map(|e| e.project_id));
    used.extend(repositories.iter().filter_map(|r| r.project_id));
    document
        .projects
        .iter()
        .flatten()
        .filter(|p| used.contains(&p.id))
        .cloned()
        .collect()
}

/// Repositories the events use, in the document's order.
fn used_repositories(
    document: &v1::ExportDocument,
    events: &[v1::ActivityEvent],
) -> Vec<v1::Repository> {
    let used: BTreeSet<&str> = events
        .iter()
        .filter_map(|e| e.repository_id.as_deref())
        .collect();
    document
        .repositories
        .iter()
        .flatten()
        .filter(|r| used.contains(r.id.as_str()))
        .cloned()
        .collect()
}

fn json_len<T: Serialize>(value: &T) -> usize {
    serde_json::to_vec(value).map_or(usize::MAX, |bytes| bytes.len())
}

fn to_u32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

// ----- get_status ------------------------------------------------------------------------

/// `get_status` from the database state, the flags and the current time in `tz` (the
/// OS zone, named `time_zone_name` when known).
#[must_use]
pub fn status<Tz: TimeZone>(
    database: DatabaseState,
    exposure: Exposure,
    now: DateTime<Utc>,
    tz: &Tz,
    time_zone_name: Option<String>,
) -> Status {
    let local = now.with_timezone(tz);
    let expected = Source::expected_schema_version();
    let (state, schema_version, message) = match database {
        DatabaseState::Ready => (DatabaseStateView::Ready, Some(expected), None),
        DatabaseState::Missing => (
            DatabaseStateView::Missing,
            None,
            Some(
                "No Worklog Assistant database found at the configured path; start the app \
                 once, or pass --db with the right path"
                    .to_owned(),
            ),
        ),
        DatabaseState::Redirected => (
            DatabaseStateView::Redirected,
            None,
            Some(SourceError::Redirected.to_string()),
        ),
        DatabaseState::ServerOutdated { found } => (
            DatabaseStateView::ServerOutdated,
            Some(found),
            Some(
                "Worklog Assistant was updated; update worklog-mcp to the same version".to_owned(),
            ),
        ),
        DatabaseState::DatabaseOutdated { found } => (
            DatabaseStateView::DatabaseOutdated,
            Some(found),
            Some(
                "The database is older than worklog-mcp; start the updated app once so it can \
                 upgrade the database"
                    .to_owned(),
            ),
        ),
        DatabaseState::Busy => (
            DatabaseStateView::Busy,
            None,
            Some("The database is busy; try again in a moment".to_owned()),
        ),
        DatabaseState::Unreadable => (
            DatabaseStateView::Unreadable,
            None,
            Some("The database could not be read".to_owned()),
        ),
    };
    Status {
        server_version: SERVER_VERSION.to_owned(),
        export_schema_version: export_schema_version(exposure).to_owned(),
        database: DatabaseStatus {
            state,
            schema_version,
            expected_schema_version: expected,
            message,
        },
        time_zone: TimeZoneStatus {
            name: time_zone_name,
            utc_offset: format_offset(local.offset().fix().local_minus_utc()),
        },
        today: local.date_naive(),
        now: timestamp::format(now),
        exposure: ExposureView {
            window_titles: if exposure.window_titles {
                WindowTitles::AppSetting
            } else {
                WindowTitles::Excluded
            },
            notes: exposure.notes,
            development_activity: exposure.development_activity,
        },
        limits: Limits {
            max_range_days: MAX_RANGE_DAYS,
            response_budget_bytes: to_u32(RESPONSE_BUDGET_BYTES),
            timeline_page_items: to_u32(TIMELINE_PAGE_ITEMS),
        },
        data_use: "Whatever a tool returns is sent by your Claude client to Anthropic's API as \
                   part of the conversation. worklog-mcp itself makes no network connection \
                   and never writes to the database."
            .to_owned(),
    }
}

/// The export schema version the server builds with these flags.
#[must_use]
pub const fn export_schema_version(exposure: Exposure) -> &'static str {
    if exposure.development_activity {
        v1::SCHEMA_VERSION_1_2
    } else {
        v1::SCHEMA_VERSION_1_1
    }
}

fn format_offset(seconds: i32) -> String {
    let sign = if seconds < 0 { '-' } else { '+' };
    let minutes = seconds.unsigned_abs() / 60;
    format!("{sign}{:02}:{:02}", minutes / 60, minutes % 60)
}

// ----- list_days -------------------------------------------------------------------------

/// `list_days`: one row per date with totals, entry summary and review state.
#[must_use]
pub fn list_days(exposed: &ExposedDocument) -> DaysView {
    let document = exposed.document();
    DaysView {
        range: range_view(document),
        export_schema_version: document.schema_version.clone(),
        days: document
            .days
            .iter()
            .map(|day| DayRow {
                date: day.date,
                tracked_ms: day.summary.tracked_ms,
                active_ms: day.summary.active_ms,
                idle_ms: day.summary.idle_ms,
                unrecorded_ms: day.summary.unrecorded_ms,
                session_count: day.summary.session_count,
                entries: entries_summary(day).into(),
                review_state: review_state(day),
                event_count: day.activity.as_ref().map(|a| to_u32(a.len())),
            })
            .collect(),
    }
}

// ----- get_entries -----------------------------------------------------------------------

/// Order of groups: date, then project (by name, no project last), then category.
type GroupOrder = (Option<NaiveDate>, (bool, String, i64), u8);

const fn category_rank(category: Option<v1::Category>) -> u8 {
    match category {
        Some(v1::Category::Development) => 0,
        Some(v1::Category::MeetingDiscussion) => 1,
        Some(v1::Category::ResearchDocumentation) => 2,
        Some(v1::Category::ReviewTesting) => 3,
        Some(v1::Category::PlanningCoordination) => 4,
        Some(v1::Category::OtherWork) => 5,
        Some(v1::Category::Unclassified) => 6,
        None => 7,
    }
}

fn group_of(
    group_by: GroupBy,
    date: NaiveDate,
    entry: &v1::Entry,
    names: &BTreeMap<i64, String>,
) -> (GroupOrder, GroupKey) {
    let by_date = matches!(group_by, GroupBy::Day | GroupBy::DayProject);
    let by_project = matches!(group_by, GroupBy::Project | GroupBy::DayProject);
    let by_category = group_by == GroupBy::Category;
    let name = entry.project_id.and_then(|id| names.get(&id).cloned());
    let order = (
        by_date.then_some(date),
        if by_project {
            (
                entry.project_id.is_none(),
                name.as_deref().unwrap_or_default().to_lowercase(),
                entry.project_id.unwrap_or_default(),
            )
        } else {
            (false, String::new(), 0)
        },
        if by_category {
            category_rank(entry.category)
        } else {
            0
        },
    );
    let key = GroupKey {
        date: by_date.then_some(date),
        project_id: by_project.then_some(entry.project_id),
        project_name: by_project.then_some(name),
        category: by_category.then_some(entry.category),
    };
    (order, key)
}

/// `get_entries`: approved entries grouped by `group_by`, with per-group and range
/// totals (observed activity, observed idle and unobserved time kept apart), the
/// projects they use, and warnings for drafts, changed entries and dates not reviewed.
/// With development activity: the events of the returned dates, their repositories, and
/// the events no approved entry covers.
///
/// If the response would exceed [`RESPONSE_BUDGET_BYTES`], it keeps the totals of the
/// whole range and the entries of as many leading dates as fit (at least one), with
/// `truncated.nextStartDate` for the rest.
#[must_use]
pub fn get_entries(exposed: &ExposedDocument, group_by: GroupBy) -> EntriesView {
    let document = exposed.document();
    let day_count = document.days.len();
    let mut view = entries_view(document, group_by, day_count);
    if json_len(&view) <= RESPONSE_BUDGET_BYTES {
        return view;
    }
    for included in (1..day_count).rev() {
        view = entries_view(document, group_by, included);
        if json_len(&view) <= RESPONSE_BUDGET_BYTES {
            break;
        }
    }
    view
}

fn entries_view(document: &v1::ExportDocument, group_by: GroupBy, included: usize) -> EntriesView {
    let names: BTreeMap<i64, String> = document
        .projects
        .iter()
        .flatten()
        .map(|p| (p.id, p.name.clone()))
        .collect();
    let returned = &document.days[..included.min(document.days.len())];

    let mut totals = EntryTotals::default();
    let mut groups: BTreeMap<GroupOrder, Group> = BTreeMap::new();
    let mut warnings = Warnings::default();
    for (index, day) in document.days.iter().enumerate() {
        let summary = entries_summary(day);
        if summary.draft_count > 0 {
            warnings.draft_days.push(DraftDay {
                date: day.date,
                draft_count: summary.draft_count,
            });
        }
        if review_state(day) == ReviewState::NotReviewed {
            warnings.not_reviewed_dates.push(day.date);
        }
        for entry in entries(day) {
            totals.add(entry);
            if !entry.changes.is_empty() {
                warnings.changed_entries.push(ChangedEntry {
                    date: day.date,
                    entry_id: entry.id,
                    changes: entry.changes.clone(),
                });
            }
            let (order, key) = group_of(group_by, day.date, entry, &names);
            let group = groups.entry(order).or_insert_with(|| Group {
                key,
                totals: EntryTotals::default(),
                entries: Vec::new(),
            });
            group.totals.add(entry);
            if index < included {
                group.entries.push(DatedEntry {
                    date: day.date,
                    entry: entry.clone(),
                });
            }
        }
    }

    let with_activity = has_activity(document);
    let returned_events: Vec<v1::ActivityEvent> = returned
        .iter()
        .flat_map(|d| events(d).iter().cloned())
        .collect();
    let repositories = used_repositories(document, &returned_events);
    if with_activity {
        warnings.uncovered_activity_ids = Some(
            returned_events
                .iter()
                .filter(|e| e.entry_ids.is_empty())
                .map(|e| e.id.clone())
                .collect(),
        );
    }
    let projects = used_projects(
        document,
        returned.iter().flat_map(entries),
        &returned_events,
        &repositories,
    );
    let truncated = document.days.get(included).map(|next| Truncated {
        message: format!(
            "Entries of {} to {} are not included, to stay within the response size; totals \
             and warnings cover the whole range. Call get_entries again with startDate {} for \
             the rest.",
            next.date, document.range.end_date, next.date
        ),
        next_start_date: Some(next.date),
        next_cursor: None,
    });

    EntriesView {
        range: range_view(document),
        export_schema_version: document.schema_version.clone(),
        group_by,
        totals,
        groups: groups.into_values().collect(),
        projects,
        repositories: with_activity.then_some(repositories),
        activity: with_activity.then_some(returned_events),
        warnings,
        truncated,
    }
}

// ----- get_day ---------------------------------------------------------------------------

const CURSOR_PREFIX: &str = "tl1";

/// An opaque timeline cursor: the date, the index of the next item, and the start of
/// the last item returned (so items appended later, as on a day you are still tracking,
/// keep the cursor valid, while any other change restarts it).
fn make_cursor(date: NaiveDate, next: usize, last: &v1::TimelineEntry) -> String {
    format!(
        "{CURSOR_PREFIX}:{date}:{next}:{}",
        last.start().timestamp_millis()
    )
}

/// Where a cursor continues, or why it restarts.
enum CursorStart {
    At(usize),
    Restart(String),
}

fn resolve_cursor(
    cursor: &str,
    date: NaiveDate,
    items: &[v1::TimelineEntry],
) -> Result<CursorStart, QueryError> {
    let bad = || {
        invalid(format!(
            "invalid cursor {cursor:?}; pass the nextCursor of the previous page, or no cursor to start at the first item"
        ))
    };
    let mut parts = cursor.split(':');
    let (Some(CURSOR_PREFIX), Some(day), Some(next), Some(anchor), None) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return Err(bad());
    };
    let day = parse_date("cursor date", day).map_err(|_| bad())?;
    let next: usize = next.parse().map_err(|_| bad())?;
    let anchor: i64 = anchor.parse().map_err(|_| bad())?;
    if next == 0 {
        return Err(bad());
    }
    if day != date {
        return Err(invalid(format!(
            "the cursor belongs to {day}, not {date}; pass it with the same date"
        )));
    }
    let still_there = next <= items.len()
        && items
            .get(next - 1)
            .is_some_and(|last| last.start().timestamp_millis() == anchor);
    Ok(if still_there {
        CursorStart::At(next)
    } else {
        CursorStart::Restart(format!(
            "The timeline of {date} changed since the cursor was made; this page restarts at the first item."
        ))
    })
}

/// `get_day` for `date`, which must be a date of the document.
///
/// `summary` returns the day's summary, sessions, applications, approved entries and
/// projects (and, with development activity, its events and repositories). `timeline`
/// returns the same header with one page of the timeline instead: at most
/// [`TIMELINE_PAGE_ITEMS`] items, then cut further to [`RESPONSE_BUDGET_BYTES`] (at least
/// one item), with `truncated.nextCursor` when more follow.
///
/// # Errors
/// [`QueryError::InvalidParams`] for a date outside the document, a cursor with
/// `summary`, or a malformed cursor or one of another date. A cursor that no longer
/// matches the day restarts at the first item with a warning.
pub fn get_day(
    exposed: &ExposedDocument,
    date: NaiveDate,
    detail: Detail,
    cursor: Option<&str>,
) -> Result<DayView, QueryError> {
    let document = exposed.document();
    let day = document
        .days
        .iter()
        .find(|d| d.date == date)
        .ok_or_else(|| invalid(format!("{date} is not in the dates read")))?;
    let mut view = DayView {
        date: day.date,
        start: timestamp::format(day.start),
        end: timestamp::format(day.end),
        utc_offset_at_start: day.utc_offset_at_start.clone(),
        utc_offset_at_end: day.utc_offset_at_end.clone(),
        time_zone: document.range.time_zone.name.clone(),
        export_schema_version: document.schema_version.clone(),
        title_mode: document.privacy.title_mode,
        detail,
        review_state: review_state(day),
        summary: day.summary,
        entries_summary: entries_summary(day).into(),
        sessions: None,
        applications: None,
        entries: None,
        projects: None,
        repositories: None,
        activity: None,
        timeline: None,
    };
    match detail {
        Detail::Summary => {
            if cursor.is_some() {
                return Err(invalid(
                    "a cursor pages the timeline; pass it with detail \"timeline\"",
                ));
            }
            let events = events(day);
            let repositories = used_repositories(document, events);
            view.projects = Some(used_projects(document, entries(day), events, &repositories));
            view.sessions = Some(day.sessions.clone());
            view.applications = Some(day.applications.clone());
            view.entries = Some(entries(day).to_vec());
            if day.activity.is_some() {
                view.repositories = Some(repositories);
                view.activity = Some(events.to_vec());
            }
        }
        Detail::Timeline => {
            view.timeline = Some(timeline_page(&view, day, cursor)?);
        }
    }
    Ok(view)
}

fn timeline_page(
    header: &DayView,
    day: &v1::Day,
    cursor: Option<&str>,
) -> Result<TimelinePage, QueryError> {
    let items = &day.timeline;
    let total = items.len();
    let mut warnings = Vec::new();
    let start = match cursor
        .map(|c| resolve_cursor(c, day.date, items))
        .transpose()?
    {
        None => 0,
        Some(CursorStart::At(next)) => next,
        Some(CursorStart::Restart(warning)) => {
            warnings.push(warning);
            0
        }
    };
    let page = |count: usize| {
        let end = start + count;
        TimelinePage {
            total_items: to_u32(total),
            start_index: to_u32(start),
            items: items[start..end].to_vec(),
            // An empty page (only measured, never returned with items left) has no cursor.
            truncated: (end < total && end > start).then(|| Truncated {
                message: format!(
                    "Items {} to {end} of {total}. Call get_day again with this cursor for the rest.",
                    start + 1
                ),
                next_start_date: None,
                next_cursor: Some(make_cursor(day.date, end, &items[end - 1])),
            }),
            warnings: warnings.clone(),
        }
    };
    let size = |page: &TimelinePage| {
        let mut view = header.clone();
        view.timeline = Some(page.clone());
        json_len(&view)
    };

    let available = (total - start.min(total)).min(TIMELINE_PAGE_ITEMS);
    if available == 0 {
        return Ok(page(0));
    }
    // Estimate from the empty page (with the largest cut marker) plus each item and its
    // comma, then confirm on the real page.
    let mut placeholder = page(0);
    placeholder.truncated = Some(Truncated {
        message: format!(
            "Items {} to {} of {total}. Call get_day again with this cursor for the rest.",
            total, total
        ),
        next_start_date: None,
        next_cursor: Some(format!("{CURSOR_PREFIX}:{}:{total}:{}", day.date, i64::MIN)),
    });
    let mut used = size(&placeholder);
    let mut count = 0;
    for item in &items[start..start + available] {
        let added = json_len(item) + 1;
        if count > 0 && used + added > RESPONSE_BUDGET_BYTES {
            break;
        }
        used += added;
        count += 1;
    }
    let mut result = page(count);
    while count > 1 && size(&result) > RESPONSE_BUDGET_BYTES {
        count -= 1;
        result = page(count);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_must_be_exactly_yyyy_mm_dd() {
        assert_eq!(
            parse_date("date", "2026-12-07").unwrap(),
            NaiveDate::from_ymd_opt(2026, 12, 7).unwrap()
        );
        for bad in [
            "",
            "2026-12-7",
            "2026-1-07",
            "2026-13-01",
            "2026-02-30",
            "07-12-2026",
            "2026/12/07",
            "2026-12-07T00:00",
            " 2026-12-07",
            "yesterday",
        ] {
            let err = parse_date("date", bad).unwrap_err();
            assert!(
                matches!(&err, QueryError::InvalidParams(m) if m.contains("YYYY-MM-DD")),
                "{bad}: {err}"
            );
        }
    }

    #[test]
    fn ranges_are_ordered_and_at_most_31_dates() {
        let range = parse_range("2026-12-01", "2026-12-31").unwrap();
        assert_eq!(range.dates().count(), 31);
        assert_eq!(
            parse_range("2026-12-07", "2026-12-07")
                .unwrap()
                .dates()
                .count(),
            1
        );
        let after = parse_range("2026-12-08", "2026-12-07").unwrap_err();
        assert!(
            after.to_string().contains("before the start date"),
            "{after}"
        );
        let long = parse_range("2026-12-01", "2027-01-01").unwrap_err();
        assert!(long.to_string().contains("32 days"), "{long}");
        let bad = parse_range("2026-12-01", "tomorrow").unwrap_err();
        assert!(bad.to_string().contains("endDate"), "{bad}");
    }

    #[test]
    fn group_by_and_detail_accept_only_their_values() {
        assert_eq!(
            "dayProject".parse::<GroupBy>().unwrap(),
            GroupBy::DayProject
        );
        assert_eq!(GroupBy::default(), GroupBy::DayProject);
        for (text, value) in [
            ("none", GroupBy::None),
            ("day", GroupBy::Day),
            ("project", GroupBy::Project),
            ("category", GroupBy::Category),
        ] {
            assert_eq!(text.parse::<GroupBy>().unwrap(), value);
            assert_eq!(serde_json::to_value(value).unwrap(), text);
        }
        assert!("day_project".parse::<GroupBy>().is_err());
        assert!(serde_json::from_str::<GroupBy>("\"week\"").is_err());
        assert_eq!(Detail::default(), Detail::Summary);
        assert_eq!("timeline".parse::<Detail>().unwrap(), Detail::Timeline);
        assert!("full".parse::<Detail>().is_err());
    }

    #[test]
    fn offsets_are_signed_hours_and_minutes() {
        assert_eq!(format_offset(7 * 3600), "+07:00");
        assert_eq!(format_offset(0), "+00:00");
        assert_eq!(format_offset(-(3 * 3600 + 30 * 60)), "-03:30");
        assert_eq!(format_offset(5 * 3600 + 45 * 60), "+05:45");
    }
}
