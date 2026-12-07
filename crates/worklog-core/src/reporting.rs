//! Daily reporting: turns stored sessions, activities and idle periods into the numbers
//! and timeline shown on the dashboard (ADR-0006).
//!
//! Everything here is pure: callers load the rows (already privacy-filtered on read) and
//! pass them in, together with the day window and, for a session this process is
//! tracking, the live tail. Nothing is written.
//!
//! Rules:
//! - A day is a local calendar day, converted to a UTC window by [`local_day_bounds`].
//!   Sessions and segments are clipped to the window, so one crossing midnight is split
//!   across both days.
//! - Active time is the sum of clipped activities, idle time the sum of clipped idle
//!   periods, tracked time their total. Unrecorded gaps (sleep) are never counted.
//! - Excluded activities count as active time under one anonymous bucket.
//! - A gap row is shown wherever neighbouring segments (or a segment and the session
//!   edge) are further apart than the tracker's gap threshold.

use std::collections::HashMap;

use chrono::{DateTime, NaiveDate, NaiveTime, TimeDelta, TimeZone, Utc};
use serde::Serialize;
use thiserror::Error;

use crate::ids::SessionId;
use crate::model::{
    Activity, ActivityDetails, IdlePeriod, IdleReason, SessionStatus, TitleState, TrackingSession,
};

/// A local calendar day as a half-open UTC window `[start, end)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DayWindow {
    /// The local calendar date.
    pub date: NaiveDate,
    /// First instant of the day (UTC).
    pub start: DateTime<Utc>,
    /// First instant of the next day (UTC).
    pub end: DateTime<Utc>,
}

/// Reporting failure.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ReportError {
    /// The date cannot be represented in the time zone.
    #[error("date {0} is outside the supported range")]
    DateOutOfRange(NaiveDate),
}

/// The UTC window of the local calendar day `date` in `tz`.
///
/// The day runs from the first local instant of `date` to the first local instant of the
/// next date, so daylight-saving days are 23 or 25 hours long. When local midnight does
/// not exist (a DST jump at midnight) the day starts at the first valid local time; when
/// it occurs twice, the earlier occurrence is used.
///
/// # Errors
///
/// [`ReportError::DateOutOfRange`] for dates at the edge of chrono's range.
pub fn local_day_bounds<Tz: TimeZone>(date: NaiveDate, tz: &Tz) -> Result<DayWindow, ReportError> {
    let out_of_range = || ReportError::DateOutOfRange(date);
    let start = first_local_instant(date, tz).ok_or_else(out_of_range)?;
    let next = date.succ_opt().ok_or_else(out_of_range)?;
    let end = first_local_instant(next, tz).ok_or_else(out_of_range)?;
    Ok(DayWindow { date, start, end })
}

fn first_local_instant<Tz: TimeZone>(date: NaiveDate, tz: &Tz) -> Option<DateTime<Utc>> {
    let midnight = date.and_time(NaiveTime::MIN);
    // DST gaps are at most a few hours; scanning minute by minute finds the first valid
    // local time after a skipped midnight.
    (0..24 * 60).find_map(|minute| {
        let local = midnight.checked_add_signed(TimeDelta::minutes(minute))?;
        tz.from_local_datetime(&local)
            .earliest()
            .map(|at| at.with_timezone(&Utc))
    })
}

/// Rows overlapping a day, as loaded from storage (activities already privacy-filtered).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DayRecords {
    /// Sessions overlapping the day.
    pub sessions: Vec<TrackingSession>,
    /// Activities of those sessions overlapping the day.
    pub activities: Vec<Activity>,
    /// Idle periods of those sessions overlapping the day.
    pub idle_periods: Vec<IdlePeriod>,
}

/// Kind of the segment a live tracker is currently extending.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveSegmentKind {
    /// An activity.
    Activity,
    /// An idle period.
    Idle,
}

/// The session this process is tracking right now. Its open segment is only persisted
/// every checkpoint, so for display it is extended to `now`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LiveTail {
    /// The running session.
    pub session_id: SessionId,
    /// The open segment, if any: its kind and start time.
    pub open_segment: Option<(LiveSegmentKind, DateTime<Utc>)>,
}

/// Totals for one day, in milliseconds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DailySummary {
    /// Active plus idle time.
    pub tracked_ms: i64,
    /// Time in activities (including excluded ones).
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
    /// Of those, sessions that ended without Stop.
    pub interrupted_count: u32,
}

/// What an [`AppUsage`] row stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AppKind {
    /// A named application.
    Application,
    /// Activities hidden by an `exclude` rule, without identity.
    Excluded,
    /// Activities whose process could not be identified.
    Unknown,
}

/// Active time spent in one application during the day.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppUsage {
    /// Stable grouping key (lower-case process name, or `excluded` / `unknown`).
    pub key: String,
    /// What the row stands for.
    pub kind: AppKind,
    /// Display name (most used spelling); `None` for excluded and unknown rows.
    pub name: Option<String>,
    /// An executable path seen for this application, if any.
    pub executable_path: Option<String>,
    /// Active time in this application.
    pub active_ms: i64,
    /// Fraction of the day's active time, `0.0..=1.0`.
    pub share: f64,
    /// Number of activity rows (separate stretches) in this application.
    pub activity_count: u32,
}

/// One row of a session's timeline, clipped to the day.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TimelineEntry {
    /// Time in an application.
    #[serde(rename_all = "camelCase")]
    Activity {
        /// Start (UTC).
        started_at: DateTime<Utc>,
        /// End (UTC).
        ended_at: DateTime<Utc>,
        /// Length in milliseconds.
        duration_ms: i64,
        /// Privacy-filtered application details.
        app: ActivityDetails,
    },
    /// Idle time.
    #[serde(rename_all = "camelCase")]
    Idle {
        /// Start (UTC).
        started_at: DateTime<Utc>,
        /// End (UTC).
        ended_at: DateTime<Utc>,
        /// Length in milliseconds.
        duration_ms: i64,
        /// Why it is idle.
        reason: IdleReason,
    },
    /// Time inside the session that was not recorded (sleep, hibernate).
    #[serde(rename_all = "camelCase")]
    Gap {
        /// Start (UTC).
        started_at: DateTime<Utc>,
        /// End (UTC).
        ended_at: DateTime<Utc>,
        /// Length in milliseconds.
        duration_ms: i64,
    },
}

/// A session's part of the day.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionTimeline {
    /// The stored session.
    pub session: TrackingSession,
    /// Start of the session within the day (UTC).
    pub started_at: DateTime<Utc>,
    /// End of the session within the day (UTC); `now` for the live session.
    pub ended_at: DateTime<Utc>,
    /// The session began on an earlier day.
    pub starts_before_day: bool,
    /// The session continues into the next day.
    pub ends_after_day: bool,
    /// This process is tracking the session right now.
    pub live: bool,
    /// Active time of the session within the day.
    pub active_ms: i64,
    /// Idle time of the session within the day.
    pub idle_ms: i64,
    /// Activities, idle periods and gaps in time order.
    pub entries: Vec<TimelineEntry>,
}

/// Everything the dashboard shows for one day.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyDashboard {
    /// The day.
    pub day: DayWindow,
    /// When the report was built (UTC).
    pub generated_at: DateTime<Utc>,
    /// Totals.
    pub summary: DailySummary,
    /// Active time per application, most used first.
    pub apps: Vec<AppUsage>,
    /// Sessions overlapping the day, in start order.
    pub sessions: Vec<SessionTimeline>,
}

#[derive(Debug, Clone)]
enum SegmentKind {
    Activity(ActivityDetails),
    Idle(IdleReason),
}

#[derive(Debug, Clone)]
struct Segment {
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    kind: SegmentKind,
}

#[derive(Debug, Default)]
struct AppAccumulator {
    names: HashMap<String, i64>,
    executable_path: Option<String>,
    active_ms: i64,
    activity_count: u32,
}

fn millis(from: DateTime<Utc>, to: DateTime<Utc>) -> i64 {
    (to - from).num_milliseconds().max(0)
}

/// Builds the dashboard for `day` from `records`.
///
/// `gap_threshold` is the tracker's gap threshold; `live` names the session this process
/// is tracking (if any) so its open segment and end are extended to `now` for display.
#[must_use]
pub fn build_daily_dashboard(
    day: DayWindow,
    records: DayRecords,
    gap_threshold: TimeDelta,
    live: Option<LiveTail>,
    now: DateTime<Utc>,
) -> DailyDashboard {
    let DayRecords {
        mut sessions,
        activities,
        idle_periods,
    } = records;

    let mut segments: HashMap<SessionId, Vec<Segment>> = HashMap::new();
    for activity in activities {
        segments
            .entry(activity.session_id)
            .or_default()
            .push(Segment {
                start: activity.started_at,
                end: activity.ended_at,
                kind: SegmentKind::Activity(activity.details),
            });
    }
    for idle in idle_periods {
        segments.entry(idle.session_id).or_default().push(Segment {
            start: idle.started_at,
            end: idle.ended_at,
            kind: SegmentKind::Idle(idle.reason),
        });
    }

    sessions.sort_by_key(|s| (s.started_at, s.id));
    let mut summary = DailySummary::default();
    let mut apps: HashMap<(AppKind, String), AppAccumulator> = HashMap::new();
    let mut timelines = Vec::with_capacity(sessions.len());

    for session in sessions {
        let is_live = session.status == SessionStatus::Active
            && live.is_some_and(|l| l.session_id == session.id);
        let session_end = if is_live {
            now.max(session.last_heartbeat_at)
        } else {
            session.ended_at.unwrap_or(session.last_heartbeat_at)
        };
        let overlaps = session.started_at < day.end
            && (session_end > day.start || session.started_at >= day.start);
        if !overlaps {
            continue;
        }
        let clipped_start = session.started_at.max(day.start);
        let clipped_end = session_end.min(day.end).max(clipped_start);

        let mut own = segments.remove(&session.id).unwrap_or_default();
        if is_live {
            extend_live_segment(&mut own, live.and_then(|l| l.open_segment), now);
        }
        own.sort_by_key(|s| s.start);

        let mut timeline = SessionTimeline {
            started_at: clipped_start,
            ended_at: clipped_end,
            starts_before_day: session.started_at < day.start,
            ends_after_day: session_end > day.end,
            live: is_live,
            active_ms: 0,
            idle_ms: 0,
            entries: Vec::with_capacity(own.len()),
            session,
        };
        let mut cursor = clipped_start;
        for segment in own {
            let start = segment.start.max(clipped_start);
            let end = segment.end.min(clipped_end);
            if end <= start {
                continue;
            }
            push_gap(&mut timeline, &mut summary, cursor, start, gap_threshold);
            let duration_ms = millis(start, end);
            match segment.kind {
                SegmentKind::Activity(app) => {
                    timeline.active_ms += duration_ms;
                    summary.active_ms += duration_ms;
                    record_app(&mut apps, &app, duration_ms);
                    timeline.entries.push(TimelineEntry::Activity {
                        started_at: start,
                        ended_at: end,
                        duration_ms,
                        app,
                    });
                }
                SegmentKind::Idle(reason) => {
                    timeline.idle_ms += duration_ms;
                    summary.idle_ms += duration_ms;
                    match reason {
                        IdleReason::Inactivity => summary.inactivity_ms += duration_ms,
                        IdleReason::Locked => summary.locked_ms += duration_ms,
                    }
                    timeline.entries.push(TimelineEntry::Idle {
                        started_at: start,
                        ended_at: end,
                        duration_ms,
                        reason,
                    });
                }
            }
            cursor = cursor.max(end);
        }
        push_gap(
            &mut timeline,
            &mut summary,
            cursor,
            clipped_end,
            gap_threshold,
        );

        summary.session_count += 1;
        if timeline.session.status == SessionStatus::Interrupted {
            summary.interrupted_count += 1;
        }
        timelines.push(timeline);
    }
    summary.tracked_ms = summary.active_ms + summary.idle_ms;

    DailyDashboard {
        day,
        generated_at: now,
        apps: finish_apps(apps, summary.active_ms),
        summary,
        sessions: timelines,
    }
}

/// Extends the stored open segment of the live session to `now`.
fn extend_live_segment(
    segments: &mut [Segment],
    open: Option<(LiveSegmentKind, DateTime<Utc>)>,
    now: DateTime<Utc>,
) {
    let Some((kind, started_at)) = open else {
        return;
    };
    let matching = segments.iter_mut().rev().find(|s| {
        s.start == started_at
            && matches!(
                (&s.kind, kind),
                (SegmentKind::Activity(_), LiveSegmentKind::Activity)
                    | (SegmentKind::Idle(_), LiveSegmentKind::Idle)
            )
    });
    if let Some(segment) = matching {
        segment.end = segment.end.max(now);
    }
}

fn push_gap(
    timeline: &mut SessionTimeline,
    summary: &mut DailySummary,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    threshold: TimeDelta,
) {
    if to - from > threshold {
        let duration_ms = millis(from, to);
        summary.unrecorded_ms += duration_ms;
        timeline.entries.push(TimelineEntry::Gap {
            started_at: from,
            ended_at: to,
            duration_ms,
        });
    }
}

fn record_app(
    apps: &mut HashMap<(AppKind, String), AppAccumulator>,
    app: &ActivityDetails,
    duration_ms: i64,
) {
    let (kind, key) = if app.title_state == TitleState::Excluded {
        (AppKind::Excluded, "excluded".to_owned())
    } else if let Some(name) = &app.process_name {
        (AppKind::Application, name.to_lowercase())
    } else {
        (AppKind::Unknown, "unknown".to_owned())
    };
    let acc = apps.entry((kind, key)).or_default();
    acc.active_ms += duration_ms;
    acc.activity_count += 1;
    if kind == AppKind::Application {
        if let Some(name) = &app.process_name {
            *acc.names.entry(name.clone()).or_default() += duration_ms;
        }
        if acc.executable_path.is_none() {
            acc.executable_path.clone_from(&app.executable_path);
        }
    }
}

fn finish_apps(
    apps: HashMap<(AppKind, String), AppAccumulator>,
    total_active_ms: i64,
) -> Vec<AppUsage> {
    let mut usage: Vec<AppUsage> = apps
        .into_iter()
        .map(|((kind, key), acc)| {
            let name = acc
                .names
                .into_iter()
                .max_by(|(a_name, a_ms), (b_name, b_ms)| {
                    a_ms.cmp(b_ms).then_with(|| b_name.cmp(a_name))
                })
                .map(|(name, _)| name);
            #[expect(
                clippy::cast_precision_loss,
                reason = "millisecond totals of one day are far below 2^52"
            )]
            let share = if total_active_ms > 0 {
                acc.active_ms as f64 / total_active_ms as f64
            } else {
                0.0
            };
            AppUsage {
                key,
                kind,
                name,
                executable_path: acc.executable_path,
                active_ms: acc.active_ms,
                share,
                activity_count: acc.activity_count,
            }
        })
        .collect();
    usage.sort_by(|a, b| {
        b.active_ms
            .cmp(&a.active_ms)
            .then_with(|| a.key.cmp(&b.key))
    });
    usage
}

#[cfg(test)]
mod tests {
    use chrono::FixedOffset;

    use super::*;
    use crate::ids::{ActivityId, IdlePeriodId};

    const GAP: TimeDelta = TimeDelta::seconds(10);

    fn utc(s: &str) -> DateTime<Utc> {
        s.parse().unwrap()
    }

    fn date(s: &str) -> NaiveDate {
        s.parse().unwrap()
    }

    fn utc_day(d: &str) -> DayWindow {
        local_day_bounds(date(d), &Utc).unwrap()
    }

    fn session(id: i64, start: &str, end: Option<&str>, status: SessionStatus) -> TrackingSession {
        TrackingSession {
            id: SessionId(id),
            started_at: utc(start),
            ended_at: end.map(utc),
            last_heartbeat_at: utc(end.unwrap_or(start)),
            status,
        }
    }

    fn app(name: Option<&str>, state: TitleState) -> ActivityDetails {
        ActivityDetails {
            pid: name.map(|_| 1),
            process_name: name.map(str::to_owned),
            executable_path: name.map(|n| format!("C:\\Apps\\{n}")),
            window_title: None,
            title_state: state,
        }
    }

    fn activity(session: i64, start: &str, end: &str, name: &str) -> Activity {
        activity_with(session, start, end, app(Some(name), TitleState::Redacted))
    }

    fn activity_with(session: i64, start: &str, end: &str, details: ActivityDetails) -> Activity {
        Activity {
            id: ActivityId(0),
            session_id: SessionId(session),
            started_at: utc(start),
            ended_at: utc(end),
            details,
        }
    }

    fn idle(session: i64, start: &str, end: &str, reason: IdleReason) -> IdlePeriod {
        IdlePeriod {
            id: IdlePeriodId(0),
            session_id: SessionId(session),
            started_at: utc(start),
            ended_at: utc(end),
            reason,
        }
    }

    fn build(day: DayWindow, records: DayRecords) -> DailyDashboard {
        build_daily_dashboard(day, records, GAP, None, day.end)
    }

    const MIN: i64 = 60_000;

    #[test]
    fn day_bounds_follow_the_fixed_offset() {
        let tz = FixedOffset::east_opt(7 * 3600).unwrap();
        let day = local_day_bounds(date("2026-12-07"), &tz).unwrap();
        assert_eq!(day.start, utc("2026-12-06T17:00:00Z"));
        assert_eq!(day.end, utc("2026-12-07T17:00:00Z"));
    }

    #[test]
    fn dst_days_are_23_and_25_hours_long() {
        let berlin = chrono_tz::Europe::Berlin;
        let spring = local_day_bounds(date("2026-03-29"), &berlin).unwrap();
        assert_eq!(spring.start, utc("2026-03-28T23:00:00Z"));
        assert_eq!(spring.end - spring.start, TimeDelta::hours(23));
        let autumn = local_day_bounds(date("2026-10-25"), &berlin).unwrap();
        assert_eq!(autumn.start, utc("2026-10-24T22:00:00Z"));
        assert_eq!(autumn.end - autumn.start, TimeDelta::hours(25));
    }

    #[test]
    fn a_skipped_midnight_starts_the_day_at_the_first_valid_time() {
        // Beirut moves from 00:00 EET to 01:00 EEST on the last Sunday of March.
        let beirut = chrono_tz::Asia::Beirut;
        let day = local_day_bounds(date("2026-03-29"), &beirut).unwrap();
        assert_eq!(day.start, utc("2026-03-28T22:00:00Z"));
        assert_eq!(day.end, utc("2026-03-29T21:00:00Z"));
        let before = local_day_bounds(date("2026-03-28"), &beirut).unwrap();
        assert_eq!(before.end, day.start, "consecutive days must touch");
    }

    #[test]
    fn empty_day_has_zero_totals() {
        let dashboard = build(utc_day("2026-12-07"), DayRecords::default());
        assert_eq!(dashboard.summary, DailySummary::default());
        assert!(dashboard.apps.is_empty());
        assert!(dashboard.sessions.is_empty());
    }

    #[test]
    fn totals_split_active_idle_and_reasons() {
        let records = DayRecords {
            sessions: vec![session(
                1,
                "2026-12-07T09:00:00Z",
                Some("2026-12-07T10:00:00Z"),
                SessionStatus::Stopped,
            )],
            activities: vec![
                activity(
                    1,
                    "2026-12-07T09:00:00Z",
                    "2026-12-07T09:30:00Z",
                    "Code.exe",
                ),
                activity(
                    1,
                    "2026-12-07T09:40:00Z",
                    "2026-12-07T10:00:00Z",
                    "chrome.exe",
                ),
            ],
            idle_periods: vec![
                idle(
                    1,
                    "2026-12-07T09:30:00Z",
                    "2026-12-07T09:35:00Z",
                    IdleReason::Locked,
                ),
                idle(
                    1,
                    "2026-12-07T09:35:00Z",
                    "2026-12-07T09:40:00Z",
                    IdleReason::Inactivity,
                ),
            ],
        };
        let dashboard = build(utc_day("2026-12-07"), records);
        let s = dashboard.summary;
        assert_eq!(s.active_ms, 50 * MIN);
        assert_eq!(s.idle_ms, 10 * MIN);
        assert_eq!(s.locked_ms, 5 * MIN);
        assert_eq!(s.inactivity_ms, 5 * MIN);
        assert_eq!(s.tracked_ms, 60 * MIN);
        assert_eq!(s.unrecorded_ms, 0);
        assert_eq!((s.session_count, s.interrupted_count), (1, 0));
        let kinds: Vec<_> = dashboard.sessions[0]
            .entries
            .iter()
            .map(|e| match e {
                TimelineEntry::Activity { .. } => "a",
                TimelineEntry::Idle { .. } => "i",
                TimelineEntry::Gap { .. } => "g",
            })
            .collect();
        assert_eq!(kinds, ["a", "i", "i", "a"], "time order, no gaps");
    }

    #[test]
    fn a_session_crossing_midnight_is_split_between_days() {
        let records = DayRecords {
            sessions: vec![session(
                1,
                "2026-12-06T23:00:00Z",
                Some("2026-12-07T01:00:00Z"),
                SessionStatus::Stopped,
            )],
            activities: vec![activity(
                1,
                "2026-12-06T23:00:00Z",
                "2026-12-07T01:00:00Z",
                "Code.exe",
            )],
            idle_periods: vec![],
        };
        let first = build(utc_day("2026-12-06"), records.clone());
        let second = build(utc_day("2026-12-07"), records);
        assert_eq!(first.summary.active_ms, 60 * MIN);
        assert_eq!(second.summary.active_ms, 60 * MIN);
        assert!(first.sessions[0].ends_after_day && !first.sessions[0].starts_before_day);
        assert!(second.sessions[0].starts_before_day && !second.sessions[0].ends_after_day);
        assert_eq!(second.sessions[0].started_at, utc("2026-12-07T00:00:00Z"));
        assert_eq!(
            first.summary.unrecorded_ms + second.summary.unrecorded_ms,
            0
        );
    }

    #[test]
    fn a_session_ending_exactly_at_midnight_is_not_on_the_next_day() {
        let records = DayRecords {
            sessions: vec![session(
                1,
                "2026-12-06T23:00:00Z",
                Some("2026-12-07T00:00:00Z"),
                SessionStatus::Stopped,
            )],
            ..DayRecords::default()
        };
        assert_eq!(
            build(utc_day("2026-12-07"), records).summary.session_count,
            0
        );
    }

    #[test]
    fn sleep_shows_as_a_gap_and_is_never_counted() {
        let records = DayRecords {
            sessions: vec![session(
                1,
                "2026-12-07T09:00:00Z",
                Some("2026-12-07T11:00:00Z"),
                SessionStatus::Interrupted,
            )],
            activities: vec![
                activity(
                    1,
                    "2026-12-07T09:00:00Z",
                    "2026-12-07T09:30:00Z",
                    "Code.exe",
                ),
                // 5 s apart: below the threshold, no gap row.
                activity(
                    1,
                    "2026-12-07T09:30:05Z",
                    "2026-12-07T10:00:00Z",
                    "Code.exe",
                ),
                activity(
                    1,
                    "2026-12-07T10:30:00Z",
                    "2026-12-07T10:50:00Z",
                    "Code.exe",
                ),
            ],
            idle_periods: vec![],
        };
        let dashboard = build(utc_day("2026-12-07"), records);
        let gaps: Vec<_> = dashboard.sessions[0]
            .entries
            .iter()
            .filter_map(|e| match e {
                TimelineEntry::Gap {
                    started_at,
                    duration_ms,
                    ..
                } => Some((*started_at, *duration_ms)),
                _ => None,
            })
            .collect();
        assert_eq!(
            gaps,
            [
                (utc("2026-12-07T10:00:00Z"), 30 * MIN),
                (utc("2026-12-07T10:50:00Z"), 10 * MIN),
            ]
        );
        assert_eq!(dashboard.summary.unrecorded_ms, 40 * MIN);
        assert_eq!(dashboard.summary.tracked_ms, 80 * MIN - 5_000);
        assert_eq!(dashboard.summary.interrupted_count, 1);
    }

    #[test]
    fn apps_group_case_insensitively_with_excluded_and_unknown_buckets() {
        let records = DayRecords {
            sessions: vec![session(
                1,
                "2026-12-07T09:00:00Z",
                Some("2026-12-07T10:00:00Z"),
                SessionStatus::Stopped,
            )],
            activities: vec![
                activity(
                    1,
                    "2026-12-07T09:00:00Z",
                    "2026-12-07T09:20:00Z",
                    "Code.exe",
                ),
                activity(
                    1,
                    "2026-12-07T09:20:00Z",
                    "2026-12-07T09:25:00Z",
                    "code.exe",
                ),
                activity_with(
                    1,
                    "2026-12-07T09:25:00Z",
                    "2026-12-07T09:40:00Z",
                    app(None, TitleState::Excluded),
                ),
                activity_with(
                    1,
                    "2026-12-07T09:40:00Z",
                    "2026-12-07T09:50:00Z",
                    app(None, TitleState::Unavailable),
                ),
                activity(
                    1,
                    "2026-12-07T09:50:00Z",
                    "2026-12-07T10:00:00Z",
                    "Code.exe",
                ),
            ],
            idle_periods: vec![],
        };
        let apps = build(utc_day("2026-12-07"), records).apps;
        let rows: Vec<_> = apps
            .iter()
            .map(|a| (a.kind, a.name.as_deref(), a.active_ms, a.activity_count))
            .collect();
        assert_eq!(
            rows,
            [
                (AppKind::Application, Some("Code.exe"), 35 * MIN, 3),
                (AppKind::Excluded, None, 15 * MIN, 1),
                (AppKind::Unknown, None, 10 * MIN, 1),
            ]
        );
        assert!((apps.iter().map(|a| a.share).sum::<f64>() - 1.0).abs() < 1e-9);
        assert!(
            apps[1].executable_path.is_none(),
            "excluded rows stay anonymous"
        );
    }

    #[test]
    fn live_tail_extends_only_the_tracked_session_for_display() {
        let now = utc("2026-12-07T09:10:20Z");
        let mut running = session(1, "2026-12-07T09:00:00Z", None, SessionStatus::Active);
        running.last_heartbeat_at = utc("2026-12-07T09:10:00Z");
        let records = DayRecords {
            sessions: vec![running],
            activities: vec![activity(
                1,
                "2026-12-07T09:00:00Z",
                "2026-12-07T09:10:00Z",
                "Code.exe",
            )],
            idle_periods: vec![],
        };
        let day = utc_day("2026-12-07");
        let live = LiveTail {
            session_id: SessionId(1),
            open_segment: Some((LiveSegmentKind::Activity, utc("2026-12-07T09:00:00Z"))),
        };
        let with_live = build_daily_dashboard(day, records.clone(), GAP, Some(live), now);
        assert_eq!(with_live.summary.active_ms, 10 * MIN + 20_000);
        assert!(with_live.sessions[0].live);
        assert_eq!(with_live.sessions[0].ended_at, now);
        assert_eq!(with_live.summary.unrecorded_ms, 0);

        // Another process's running session is shown up to its last heartbeat.
        let other = build_daily_dashboard(day, records, GAP, None, now);
        assert_eq!(other.summary.active_ms, 10 * MIN);
        assert!(!other.sessions[0].live);
    }

    #[test]
    fn live_tail_ignores_a_segment_that_does_not_match() {
        let now = utc("2026-12-07T09:10:05Z");
        let mut running = session(1, "2026-12-07T09:00:00Z", None, SessionStatus::Active);
        running.last_heartbeat_at = utc("2026-12-07T09:10:00Z");
        let records = DayRecords {
            sessions: vec![running],
            activities: vec![activity(
                1,
                "2026-12-07T09:00:00Z",
                "2026-12-07T09:10:00Z",
                "Code.exe",
            )],
            idle_periods: vec![],
        };
        let live = LiveTail {
            session_id: SessionId(1),
            open_segment: Some((LiveSegmentKind::Idle, utc("2026-12-07T09:00:00Z"))),
        };
        let dashboard = build_daily_dashboard(utc_day("2026-12-07"), records, GAP, Some(live), now);
        assert_eq!(dashboard.summary.active_ms, 10 * MIN);
    }

    #[test]
    fn dashboard_serializes_camel_case_with_tagged_entries() {
        let records = DayRecords {
            sessions: vec![session(
                1,
                "2026-12-07T09:00:00Z",
                Some("2026-12-07T09:01:00Z"),
                SessionStatus::Stopped,
            )],
            activities: vec![activity(
                1,
                "2026-12-07T09:00:00Z",
                "2026-12-07T09:01:00Z",
                "Code.exe",
            )],
            idle_periods: vec![],
        };
        let json = serde_json::to_value(build(utc_day("2026-12-07"), records)).unwrap();
        assert_eq!(json["day"]["date"], "2026-12-07");
        assert_eq!(json["summary"]["activeMs"], MIN);
        assert_eq!(json["apps"][0]["kind"], "application");
        let entry = &json["sessions"][0]["entries"][0];
        assert_eq!(entry["kind"], "activity");
        assert_eq!(entry["durationMs"], MIN);
        assert_eq!(entry["app"]["processName"], "Code.exe");
    }
}
