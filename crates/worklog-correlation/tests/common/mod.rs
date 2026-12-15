//! Fixtures for the day-ledger tests: builders, a seeded random day generator and
//! checks against the input rows. No clock, no randomness without a seed.
#![allow(dead_code, reason = "each test binary uses a different part")]

use chrono::{DateTime, NaiveDate, TimeDelta, TimeZone, Utc};
use worklog_core::{
    Activity, ActivityDetails, ActivityId, DayRecords, DayWindow, IdlePeriod, IdlePeriodId,
    IdleReason, LiveTail, SessionId, SessionStatus, TitleState, TrackingSession,
    build_daily_dashboard, local_day_bounds,
};
use worklog_correlation::{DayLedger, RowRef, SegmentKind, build_day_ledger};

/// The tracker's default gap threshold, `max(3 × 2 s, 10 s)`.
pub const GAP: TimeDelta = TimeDelta::seconds(10);
pub const SEC: i64 = 1_000;
pub const MIN: i64 = 60_000;
pub const HOUR: i64 = 3_600_000;

pub fn utc(s: &str) -> DateTime<Utc> {
    s.parse().expect("valid UTC timestamp")
}

pub fn date(s: &str) -> NaiveDate {
    s.parse().expect("valid date")
}

pub fn utc_day(d: &str) -> DayWindow {
    local_day_bounds(date(d), &Utc).expect("day bounds")
}

pub fn tz_day<Tz: TimeZone>(d: &str, tz: &Tz) -> DayWindow {
    local_day_bounds(date(d), tz).expect("day bounds")
}

pub fn ms(at: DateTime<Utc>) -> i64 {
    at.timestamp_millis()
}

pub fn at_ms(ms: i64) -> DateTime<Utc> {
    DateTime::from_timestamp_millis(ms).expect("valid millis")
}

pub fn session(id: i64, start: &str, end: Option<&str>, status: SessionStatus) -> TrackingSession {
    TrackingSession {
        id: SessionId(id),
        started_at: utc(start),
        ended_at: end.map(utc),
        last_heartbeat_at: utc(end.unwrap_or(start)),
        status,
    }
}

pub fn stopped(id: i64, start: &str, end: &str) -> TrackingSession {
    session(id, start, Some(end), SessionStatus::Stopped)
}

pub fn details(name: &str) -> ActivityDetails {
    ActivityDetails {
        pid: Some(1),
        process_name: Some(name.to_owned()),
        executable_path: Some(format!("C:\\Apps\\{name}")),
        window_title: None,
        title_state: TitleState::Redacted,
    }
}

pub fn activity(id: i64, session: i64, start: &str, end: &str) -> Activity {
    Activity {
        id: ActivityId(id),
        session_id: SessionId(session),
        started_at: utc(start),
        ended_at: utc(end),
        details: details("code.exe"),
    }
}

pub fn idle(id: i64, session: i64, start: &str, end: &str, reason: IdleReason) -> IdlePeriod {
    IdlePeriod {
        id: IdlePeriodId(id),
        session_id: SessionId(session),
        started_at: utc(start),
        ended_at: utc(end),
        reason,
    }
}

pub fn records(
    sessions: Vec<TrackingSession>,
    activities: Vec<Activity>,
    idle_periods: Vec<IdlePeriod>,
) -> DayRecords {
    DayRecords {
        sessions,
        activities,
        idle_periods,
    }
}

/// Builds the ledger with no live session, `now` at the end of the day.
pub fn ledger(day: DayWindow, records: &DayRecords) -> DayLedger {
    build_day_ledger(day, records, GAP, None, day.end)
}

/// Builds the ledger and checks every invariant, including those against the rows.
pub fn checked(
    day: DayWindow,
    records: &DayRecords,
    live: Option<LiveTail>,
    now: DateTime<Utc>,
) -> DayLedger {
    let ledger = build_day_ledger(day, records, GAP, live, now);
    assert_eq!(ledger.check(), Ok(()), "ledger invariants");
    assert_within_rows(&ledger, records);
    ledger
}

/// Every activity and idle segment lies inside its row, its session and the day.
pub fn assert_within_rows(ledger: &DayLedger, records: &DayRecords) {
    for segment in &ledger.segments {
        let (row_start, row_end, session) = match segment.kind {
            SegmentKind::Activity {
                activity_id,
                session_id,
            } => {
                let row = records
                    .activities
                    .iter()
                    .find(|a| a.id == activity_id && a.session_id == session_id)
                    .expect("activity segment names an input row");
                (row.started_at, row.ended_at, session_id)
            }
            SegmentKind::Idle {
                idle_period_id,
                session_id,
                ..
            } => {
                let row = records
                    .idle_periods
                    .iter()
                    .find(|i| i.id == idle_period_id && i.session_id == session_id)
                    .expect("idle segment names an input row");
                (row.started_at, row.ended_at, session_id)
            }
            _ => continue,
        };
        assert!(
            segment.start >= row_start && segment.end <= row_end,
            "{segment:?} outside its row"
        );
        let span = ledger
            .sessions
            .iter()
            .find(|s| s.session_id == session)
            .expect("segment session is listed");
        assert!(
            segment.start >= span.start && segment.end <= span.end,
            "{segment:?} outside its session"
        );
    }
}

/// Total milliseconds of segments matching `pred`.
pub fn sum(ledger: &DayLedger, pred: impl Fn(&SegmentKind) -> bool) -> i64 {
    ledger
        .segments
        .iter()
        .filter(|s| pred(&s.kind))
        .map(|s| s.duration_ms)
        .sum()
}

/// Milliseconds owned by one row.
pub fn owned_by(ledger: &DayLedger, row: RowRef) -> i64 {
    sum(ledger, |k| match (k, row) {
        (SegmentKind::Activity { activity_id, .. }, RowRef::Activity(id)) => *activity_id == id,
        (SegmentKind::Idle { idle_period_id, .. }, RowRef::Idle(id)) => *idle_period_id == id,
        _ => false,
    })
}

/// The dashboard summary for the same inputs.
pub fn dashboard(
    day: DayWindow,
    records: &DayRecords,
    live: Option<LiveTail>,
    now: DateTime<Utc>,
) -> worklog_core::DailySummary {
    build_daily_dashboard(day, records.clone(), GAP, live, now).summary
}

/// A small deterministic generator (64-bit LCG, Knuth's constants).
#[derive(Debug, Clone)]
pub struct Lcg(u64);

impl Lcg {
    pub fn new(seed: u64) -> Self {
        Self(
            seed.wrapping_mul(2_862_933_555_777_941_757)
                .wrapping_add(3_037_000_493),
        )
    }

    pub fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }

    /// Uniform in `lo..hi` (`hi > lo`).
    pub fn range(&mut self, lo: i64, hi: i64) -> i64 {
        let span = u64::try_from(hi - lo).expect("hi > lo");
        lo + i64::try_from(self.next() % span).expect("fits")
    }

    pub fn chance(&mut self, percent: u64) -> bool {
        self.next() % 100 < percent
    }

    /// Fisher–Yates shuffle.
    pub fn shuffle<T>(&mut self, items: &mut [T]) {
        for i in (1..items.len()).rev() {
            let j = usize::try_from(self.next()).expect("fits") % (i + 1);
            items.swap(i, j);
        }
    }
}

/// Options for [`random_day`].
#[derive(Debug, Clone, Copy)]
pub struct Shape {
    /// Sessions to generate.
    pub sessions: usize,
    /// Rows per session, at most.
    pub rows_per_session: usize,
    /// Percent chance a session starts before the previous one ended (a clock change).
    pub cross_session_overlap: u64,
    /// Percent chance a row overlaps its predecessor within a session (corrupt data).
    pub within_session_overlap: u64,
}

impl Shape {
    pub const CLEAN: Self = Self {
        sessions: 4,
        rows_per_session: 40,
        cross_session_overlap: 0,
        within_session_overlap: 0,
    };
}

/// A random day of tracking around `day`, starting a few hours before it and possibly
/// ending after it. Rows follow the tracker's rules (ordered, non-overlapping within a
/// session, idle at least 5 minutes, sleep gaps) unless `shape` asks for overlaps.
pub fn random_day(rng: &mut Lcg, day: DayWindow, shape: Shape) -> DayRecords {
    let mut out = DayRecords::default();
    let mut cursor = ms(day.start) - rng.range(0, 3 * HOUR);
    let mut next_row_id = 1;
    for index in 0..shape.sessions {
        let session_id = i64::try_from(index).expect("fits") + 1;
        if index > 0 && rng.chance(shape.cross_session_overlap) {
            cursor -= rng.range(MIN, 2 * HOUR);
        } else {
            cursor += rng.range(0, 3 * HOUR);
        }
        let started = cursor;
        let mut t = started + rng.range(0, 5 * SEC);
        let rows =
            usize::try_from(rng.range(0, i64::try_from(shape.rows_per_session).expect("fits") + 1))
                .expect("fits");
        for _ in 0..rows {
            if rng.chance(8) {
                t += rng.range(11 * SEC, 2 * HOUR); // sleep: nothing recorded
            } else if rng.chance(30) {
                t += rng.range(1, 8 * SEC); // a short hole between polls
            }
            let mut start = t;
            if rng.chance(shape.within_session_overlap) {
                start -= rng.range(1, 10 * MIN);
            }
            let id = next_row_id;
            next_row_id += 1;
            if rng.chance(20) {
                let end = t + rng.range(5 * MIN, 90 * MIN);
                let reason = if rng.chance(40) {
                    IdleReason::Locked
                } else {
                    IdleReason::Inactivity
                };
                out.idle_periods.push(IdlePeriod {
                    id: IdlePeriodId(id),
                    session_id: SessionId(session_id),
                    started_at: at_ms(start),
                    ended_at: at_ms(end),
                    reason,
                });
                t = end;
            } else {
                let end = t + rng.range(SEC, 40 * MIN);
                out.activities.push(Activity {
                    id: ActivityId(id),
                    session_id: SessionId(session_id),
                    started_at: at_ms(start),
                    ended_at: at_ms(end),
                    details: details(if id % 3 == 0 {
                        "chrome.exe"
                    } else {
                        "code.exe"
                    }),
                });
                t = end;
            }
        }
        let ended = t + rng.range(0, 20 * SEC);
        let interrupted = rng.chance(25);
        out.sessions.push(TrackingSession {
            id: SessionId(session_id),
            started_at: at_ms(started),
            ended_at: Some(at_ms(ended)),
            last_heartbeat_at: at_ms(ended),
            status: if interrupted {
                SessionStatus::Interrupted
            } else {
                SessionStatus::Stopped
            },
        });
        cursor = ended;
    }
    out
}

/// The same records with every list shuffled.
pub fn shuffled(rng: &mut Lcg, records: &DayRecords) -> DayRecords {
    let mut copy = records.clone();
    rng.shuffle(&mut copy.sessions);
    rng.shuffle(&mut copy.activities);
    rng.shuffle(&mut copy.idle_periods);
    copy
}
