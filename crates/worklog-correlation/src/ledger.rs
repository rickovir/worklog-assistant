//! The day ledger: every millisecond of a local day, owned by exactly one segment.
//!
//! Inputs are the same rows the dashboard reads (`DayRecords`, privacy-filtered on read),
//! the tracker's gap threshold and, for the session this process is tracking, the live
//! tail. Nothing is written and nothing is inferred: the ledger only says which observed
//! row, if any, owns each instant.
//!
//! Ownership, per instant of the day window:
//! 1. **Observed rows** (activities, idle periods, the live tail), each clipped to its
//!    session and to the day. When several claim the same instant, the one that started
//!    first owns it; ties go to activity, then idle, then live tail, then the lower row
//!    id. The losing claims are reported as [`Anomaly::OverlappingRows`] and never
//!    counted.
//! 2. Otherwise, **inside a session**: an unrecorded gap of the session that started
//!    first. It is `long` when longer than the gap threshold, which is what the
//!    dashboard calls unrecorded time; shorter holes are accounted too.
//! 3. Otherwise **not tracking**.

use std::collections::{BTreeSet, HashMap, HashSet};

use chrono::{DateTime, TimeDelta, Utc};
use serde::Serialize;
use worklog_core::{
    ActivityId, DayRecords, DayWindow, IdlePeriodId, IdleReason, LiveSegmentKind, LiveTail,
    SessionId, SessionStatus,
};

/// A stored row that observed time.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, serde::Deserialize,
)]
#[serde(tag = "kind", content = "id", rename_all = "camelCase")]
pub enum RowRef {
    /// An `activities` row.
    Activity(ActivityId),
    /// An `idle_periods` row.
    Idle(IdlePeriodId),
}

/// What an observed row says about the time: foreground activity, or idle and why.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(tag = "kind", content = "reason", rename_all = "camelCase")]
pub enum Observation {
    /// A foreground application was recorded.
    Activity,
    /// No input, or the workstation was locked.
    Idle(IdleReason),
}

/// Who owns a [`LedgerSegment`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum SegmentKind {
    /// Part of a stored activity.
    #[serde(rename_all = "camelCase")]
    Activity {
        /// The activity's session.
        session_id: SessionId,
        /// The activity.
        activity_id: ActivityId,
    },
    /// Part of a stored idle period.
    #[serde(rename_all = "camelCase")]
    Idle {
        /// The idle period's session.
        session_id: SessionId,
        /// The idle period.
        idle_period_id: IdlePeriodId,
        /// Inactivity or lock.
        reason: IdleReason,
    },
    /// The running session's open segment between its last checkpoint and `now`. Shown,
    /// never stored, and not yet final.
    #[serde(rename_all = "camelCase")]
    LiveTail {
        /// The running session.
        session_id: SessionId,
        /// The stored row being extended.
        extends: RowRef,
        /// What the open segment observes.
        observation: Observation,
    },
    /// Inside a session, but nothing was recorded (sleep, hibernate, or a short hole
    /// between rows).
    #[serde(rename_all = "camelCase")]
    UnrecordedGap {
        /// The session.
        session_id: SessionId,
        /// Longer than the tracker's gap threshold (what the dashboard shows as a gap).
        long: bool,
    },
    /// No session was running.
    NotTracking,
}

impl SegmentKind {
    /// The observation, for activity, idle and live-tail segments.
    #[must_use]
    pub fn observation(&self) -> Option<Observation> {
        match self {
            Self::Activity { .. } => Some(Observation::Activity),
            Self::Idle { reason, .. } => Some(Observation::Idle(*reason)),
            Self::LiveTail { observation, .. } => Some(*observation),
            Self::UnrecordedGap { .. } | Self::NotTracking => None,
        }
    }
}

/// One stretch of the day with a single owner. Segments are in time order, touch each
/// other and never overlap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LedgerSegment {
    /// Start (UTC, inclusive).
    pub start: DateTime<Utc>,
    /// End (UTC, exclusive).
    pub end: DateTime<Utc>,
    /// `end - start` in milliseconds, always positive.
    pub duration_ms: i64,
    /// Who owns it.
    pub kind: SegmentKind,
}

/// A session's part of the day.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LedgerSession {
    /// The session.
    pub session_id: SessionId,
    /// Its stored status.
    pub status: SessionStatus,
    /// This process is tracking it right now.
    pub live: bool,
    /// Its rows are final: the session is stopped or interrupted. Rows of an `active`
    /// session can still be extended or deleted by the tracker.
    pub closed: bool,
    /// Start within the day (UTC).
    pub start: DateTime<Utc>,
    /// End within the day (UTC): `now` for the live session, the last heartbeat for an
    /// active session of another process.
    pub end: DateTime<Utc>,
    /// The session began on an earlier day.
    pub starts_before_day: bool,
    /// The session continues into the next day.
    pub ends_after_day: bool,
}

/// Milliseconds per observation kind.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObservationTotals {
    /// Foreground activity.
    pub activity_ms: i64,
    /// Idle without input.
    pub inactivity_ms: i64,
    /// Idle with the workstation locked.
    pub locked_ms: i64,
}

impl ObservationTotals {
    /// Inactivity plus locked.
    #[must_use]
    pub fn idle_ms(&self) -> i64 {
        self.inactivity_ms + self.locked_ms
    }

    /// Everything.
    #[must_use]
    pub fn total_ms(&self) -> i64 {
        self.activity_ms + self.idle_ms()
    }

    fn add(&mut self, observation: Observation, ms: i64) {
        match observation {
            Observation::Activity => self.activity_ms += ms,
            Observation::Idle(IdleReason::Inactivity) => self.inactivity_ms += ms,
            Observation::Idle(IdleReason::Locked) => self.locked_ms += ms,
        }
    }
}

/// Totals of a [`DayLedger`], in milliseconds.
///
/// The partition: `window_ms = observed.total + live_tail.total + unrecorded_ms +
/// short_gap_ms + not_tracking_ms`. `overlap_discarded` is time claimed a second time by
/// overlapping rows; it is outside the partition and never counted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LedgerTotals {
    /// Length of the day window (23, 24 or 25 hours on DST days).
    pub window_ms: i64,
    /// Stored activity and idle time, each instant once.
    pub observed: ObservationTotals,
    /// The live session's open segment beyond its last checkpoint.
    pub live_tail: ObservationTotals,
    /// Unrecorded gaps longer than the gap threshold.
    pub unrecorded_ms: i64,
    /// Unrecorded holes inside sessions up to the gap threshold.
    pub short_gap_ms: i64,
    /// Outside every session.
    pub not_tracking_ms: i64,
    /// Claims that lost to an overlapping row (not part of the partition).
    pub overlap_discarded: ObservationTotals,
    /// Sessions overlapping the day.
    pub session_count: u32,
    /// Of those, sessions that ended without Stop.
    pub interrupted_count: u32,
}

impl LedgerTotals {
    /// Stored activity time.
    #[must_use]
    pub fn active_ms(&self) -> i64 {
        self.observed.activity_ms
    }

    /// Stored idle time.
    #[must_use]
    pub fn idle_ms(&self) -> i64 {
        self.observed.idle_ms()
    }

    /// Stored activity plus idle time.
    #[must_use]
    pub fn observed_ms(&self) -> i64 {
        self.observed.total_ms()
    }

    /// Unrecorded gaps (long and short) plus time outside sessions.
    #[must_use]
    pub fn unobserved_ms(&self) -> i64 {
        self.unrecorded_ms + self.short_gap_ms + self.not_tracking_ms
    }
}

/// A claim on time, as named in an anomaly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaimRef {
    /// The row's session.
    pub session_id: SessionId,
    /// The row.
    pub row: RowRef,
    /// The claim is the live extension of the row, not the stored row.
    pub live_tail: bool,
}

/// Something in the stored rows that the ledger had to resolve. Reported, never hidden
/// and never repaired in storage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Anomaly {
    /// Two rows claim the same time (within a session, or across sessions after a clock
    /// change). `kept` owns it; `discarded` is not counted there.
    #[serde(rename_all = "camelCase")]
    OverlappingRows {
        /// Start of the doubly claimed time.
        start: DateTime<Utc>,
        /// End of the doubly claimed time.
        end: DateTime<Utc>,
        /// Its length.
        duration_ms: i64,
        /// The claim that owns it.
        kept: ClaimRef,
        /// The claim that is not counted.
        discarded: ClaimRef,
    },
    /// Two sessions' spans overlap within the day.
    #[serde(rename_all = "camelCase")]
    OverlappingSessions {
        /// Start of the overlap.
        start: DateTime<Utc>,
        /// End of the overlap.
        end: DateTime<Utc>,
        /// Its length.
        duration_ms: i64,
        /// The session that started first.
        first: SessionId,
        /// The other session.
        second: SessionId,
    },
    /// Part of a row (within the day) lies outside its session's span and is not
    /// counted, as on the dashboard.
    #[serde(rename_all = "camelCase")]
    RowOutsideSession {
        /// The session.
        session_id: SessionId,
        /// The row.
        row: RowRef,
        /// Milliseconds of the row within the day but outside the session.
        outside_ms: i64,
    },
    /// A row whose session was not among the inputs. Not counted.
    #[serde(rename_all = "camelCase")]
    RowWithoutSession {
        /// The missing session.
        session_id: SessionId,
        /// The row.
        row: RowRef,
    },
    /// A row that ends before it starts. Not counted.
    #[serde(rename_all = "camelCase")]
    InvertedRow {
        /// The session.
        session_id: SessionId,
        /// The row.
        row: RowRef,
    },
}

/// The first and last observed instant of the day, and what was not observed between.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObservedSpan {
    /// First observed instant (UTC).
    pub start: DateTime<Utc>,
    /// End of the last observed instant (UTC).
    pub end: DateTime<Utc>,
    /// Unrecorded and not-tracking time between them.
    pub unobserved_ms: i64,
}

/// Every millisecond of one local day, accounted once.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DayLedger {
    /// The day.
    pub day: DayWindow,
    /// The instant the live tail was extended to.
    pub as_of: DateTime<Utc>,
    /// The tracker's gap threshold used to tell long from short gaps.
    pub gap_threshold_ms: i64,
    /// Sessions overlapping the day, in start order.
    pub sessions: Vec<LedgerSession>,
    /// The partition of the day window, in time order.
    pub segments: Vec<LedgerSegment>,
    /// Totals.
    pub totals: LedgerTotals,
    /// First to last observed instant, if anything was observed.
    pub observed_span: Option<ObservedSpan>,
    /// Data anomalies, sorted.
    pub anomalies: Vec<Anomaly>,
}

/// Who owns time while a claim is the first in the active set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Owner {
    Row {
        session: SessionId,
        row: RowRef,
        observation: Observation,
    },
    Tail {
        session: SessionId,
        row: RowRef,
        observation: Observation,
    },
    Gap {
        session: SessionId,
    },
}

impl Owner {
    fn claim_ref(self) -> Option<ClaimRef> {
        match self {
            Self::Row { session, row, .. } => Some(ClaimRef {
                session_id: session,
                row,
                live_tail: false,
            }),
            Self::Tail { session, row, .. } => Some(ClaimRef {
                session_id: session,
                row,
                live_tail: true,
            }),
            Self::Gap { .. } => None,
        }
    }

    fn observation(self) -> Option<Observation> {
        match self {
            Self::Row { observation, .. } | Self::Tail { observation, .. } => Some(observation),
            Self::Gap { .. } => None,
        }
    }
}

/// Ordering key of a claim: rank (0 observed, 1 session gap), raw start, kind order,
/// row or session id, canonical index.
type ClaimKey = (u8, i64, u8, i64, usize);

/// A merged stretch of the day: start, end and owner (`None`: not tracking).
type Piece = (i64, i64, Option<Owner>);

#[derive(Debug, Clone, Copy)]
struct Claim {
    start: i64,
    end: i64,
    key: ClaimKey,
    owner: Owner,
}

#[derive(Debug, Clone, Copy)]
struct Row {
    row: RowRef,
    session: SessionId,
    start: i64,
    end: i64,
    observation: Observation,
}

#[derive(Debug, Clone, Copy)]
struct Span {
    start: i64,
    end: i64,
    live: bool,
}

/// Builds the ledger of `day`.
///
/// The same rows, threshold, live tail and `now` as `build_daily_dashboard`; the result
/// does not depend on the order of the rows or sessions in `records`. Times are handled
/// in whole milliseconds, as stored.
#[must_use]
pub fn build_day_ledger(
    day: DayWindow,
    records: &DayRecords,
    gap_threshold: TimeDelta,
    live: Option<LiveTail>,
    now: DateTime<Utc>,
) -> DayLedger {
    let day_start = day.start.timestamp_millis();
    let day_end = day.end.timestamp_millis().max(day_start);
    let now_ms = now.timestamp_millis();
    let mut anomalies = Vec::new();

    let (sessions, spans) = day_sessions(day_start, day_end, records, live, now_ms);
    let known_sessions: HashSet<SessionId> = records.sessions.iter().map(|s| s.id).collect();
    let rows = canonical_rows(records);

    let mut claims = Vec::with_capacity(rows.len() + sessions.len() + 1);
    for row in &rows {
        if row.end < row.start {
            anomalies.push(Anomaly::InvertedRow {
                session_id: row.session,
                row: row.row,
            });
            continue;
        }
        if row.end == row.start {
            continue;
        }
        let Some(span) = spans.get(&row.session) else {
            if !known_sessions.contains(&row.session) {
                anomalies.push(Anomaly::RowWithoutSession {
                    session_id: row.session,
                    row: row.row,
                });
            }
            continue;
        };
        let in_day = overlap_ms(row.start, row.end, day_start, day_end);
        let start = row.start.max(span.start).max(day_start);
        let end = row.end.min(span.end).min(day_end);
        let counted = (end - start).max(0);
        if in_day > counted {
            anomalies.push(Anomaly::RowOutsideSession {
                session_id: row.session,
                row: row.row,
                outside_ms: in_day - counted,
            });
        }
        if end > start {
            let index = claims.len();
            claims.push(Claim {
                start,
                end,
                key: (0, row.start, kind_order(row.row), row_id(row.row), index),
                owner: Owner::Row {
                    session: row.session,
                    row: row.row,
                    observation: row.observation,
                },
            });
        }
    }

    if let Some(tail) = live_tail_claim(live, &rows, &spans, day_start, day_end, now_ms) {
        let index = claims.len();
        claims.push(Claim {
            key: (tail.key.0, tail.key.1, tail.key.2, tail.key.3, index),
            ..tail
        });
    }

    for session in &sessions {
        let start = session.start.timestamp_millis();
        let end = session.end.timestamp_millis();
        if end > start {
            let index = claims.len();
            claims.push(Claim {
                start,
                end,
                key: (1, start, 0, session.session_id.0, index),
                owner: Owner::Gap {
                    session: session.session_id,
                },
            });
        }
    }

    let gap_threshold_ms = gap_threshold.num_milliseconds();
    let (pieces, mut overlaps) = sweep(&claims, day_start, day_end);
    anomalies.append(&mut overlaps);
    anomalies.extend(session_overlaps(&sessions));
    anomalies.sort();

    let segments: Vec<LedgerSegment> = pieces
        .into_iter()
        .map(|(start, end, owner)| LedgerSegment {
            start: at(start),
            end: at(end),
            duration_ms: end - start,
            kind: segment_kind(owner, end - start, gap_threshold_ms),
        })
        .collect();

    let mut totals = LedgerTotals {
        window_ms: day_end - day_start,
        session_count: u32::try_from(sessions.len()).unwrap_or(u32::MAX),
        interrupted_count: u32::try_from(
            sessions
                .iter()
                .filter(|s| s.status == SessionStatus::Interrupted)
                .count(),
        )
        .unwrap_or(u32::MAX),
        ..LedgerTotals::default()
    };
    for segment in &segments {
        add_segment(&mut totals, segment);
    }
    for anomaly in &anomalies {
        if let Anomaly::OverlappingRows {
            duration_ms,
            discarded,
            ..
        } = anomaly
            && let Some(observation) = claim_observation(&claims, *discarded)
        {
            totals.overlap_discarded.add(observation, *duration_ms);
        }
    }

    let observed_span = observed_span(&segments);
    let ledger = DayLedger {
        day,
        as_of: now,
        gap_threshold_ms,
        sessions,
        segments,
        totals,
        observed_span,
        anomalies,
    };
    debug_assert_eq!(ledger.check(), Ok(()), "day ledger invariants");
    ledger
}

fn day_sessions(
    day_start: i64,
    day_end: i64,
    records: &DayRecords,
    live: Option<LiveTail>,
    now_ms: i64,
) -> (Vec<LedgerSession>, HashMap<SessionId, Span>) {
    let mut ordered: Vec<_> = records.sessions.iter().collect();
    ordered.sort_by_key(|s| (s.started_at, s.id, s.ended_at, s.last_heartbeat_at));
    ordered.dedup_by_key(|s| s.id);

    let mut sessions = Vec::with_capacity(ordered.len());
    let mut spans = HashMap::with_capacity(ordered.len());
    for session in ordered {
        // Exactly the dashboard's session end and day-overlap rules (ADR-0006).
        let is_live = session.status == SessionStatus::Active
            && live.is_some_and(|l| l.session_id == session.id);
        let started = session.started_at.timestamp_millis();
        let ended = if is_live {
            now_ms.max(session.last_heartbeat_at.timestamp_millis())
        } else {
            session
                .ended_at
                .unwrap_or(session.last_heartbeat_at)
                .timestamp_millis()
        };
        let overlaps = started < day_end && (ended > day_start || started >= day_start);
        if !overlaps {
            continue;
        }
        let start = started.max(day_start);
        let end = ended.min(day_end).max(start);
        spans.insert(
            session.id,
            Span {
                start,
                end,
                live: is_live,
            },
        );
        sessions.push(LedgerSession {
            session_id: session.id,
            status: session.status,
            live: is_live,
            closed: session.status != SessionStatus::Active,
            start: at(start),
            end: at(end),
            starts_before_day: started < day_start,
            ends_after_day: ended > day_end,
        });
    }
    (sessions, spans)
}

/// All rows, sorted into one canonical order so the result never depends on input order.
fn canonical_rows(records: &DayRecords) -> Vec<Row> {
    let mut rows: Vec<Row> = records
        .activities
        .iter()
        .map(|a| Row {
            row: RowRef::Activity(a.id),
            session: a.session_id,
            start: a.started_at.timestamp_millis(),
            end: a.ended_at.timestamp_millis(),
            observation: Observation::Activity,
        })
        .chain(records.idle_periods.iter().map(|i| Row {
            row: RowRef::Idle(i.id),
            session: i.session_id,
            start: i.started_at.timestamp_millis(),
            end: i.ended_at.timestamp_millis(),
            observation: Observation::Idle(i.reason),
        }))
        .collect();
    rows.sort_by_key(|r| {
        (
            r.row,
            r.session,
            r.start,
            r.end,
            matches!(r.observation, Observation::Idle(IdleReason::Locked)),
        )
    });
    rows
}

/// The live session's open segment from its stored end to `now`, as the dashboard
/// extends it: the matching row is the one of that kind starting at the open segment's
/// start (the latest by id if several do).
fn live_tail_claim(
    live: Option<LiveTail>,
    rows: &[Row],
    spans: &HashMap<SessionId, Span>,
    day_start: i64,
    day_end: i64,
    now_ms: i64,
) -> Option<Claim> {
    let live = live?;
    let span = spans.get(&live.session_id).filter(|s| s.live)?;
    let (kind, started_at) = live.open_segment?;
    let started = started_at.timestamp_millis();
    let row = rows
        .iter()
        .filter(|r| {
            r.session == live.session_id
                && r.start == started
                && r.end >= r.start
                && matches!(
                    (r.observation, kind),
                    (Observation::Activity, LiveSegmentKind::Activity)
                        | (Observation::Idle(_), LiveSegmentKind::Idle)
                )
        })
        .max_by_key(|r| r.row)?;
    let start = row.end.max(span.start).max(day_start);
    let end = now_ms.min(span.end).min(day_end);
    (end > start).then_some(Claim {
        start,
        end,
        key: (0, row.end, 2, row_id(row.row), 0),
        owner: Owner::Tail {
            session: row.session,
            row: row.row,
            observation: row.observation,
        },
    })
}

/// Splits the day at every claim boundary and gives each piece to the first claim in key
/// order. Returns the merged pieces and the overlapping-row anomalies.
fn sweep(claims: &[Claim], day_start: i64, day_end: i64) -> (Vec<Piece>, Vec<Anomaly>) {
    let mut events: Vec<(i64, usize)> = Vec::with_capacity(claims.len() * 2);
    let mut boundaries: Vec<i64> = Vec::with_capacity(claims.len() * 2 + 2);
    boundaries.push(day_start);
    boundaries.push(day_end);
    for (index, claim) in claims.iter().enumerate() {
        events.push((claim.start, index));
        events.push((claim.end, index));
        boundaries.push(claim.start);
        boundaries.push(claim.end);
    }
    events.sort_unstable();
    boundaries.sort_unstable();
    boundaries.dedup();

    let mut active: BTreeSet<ClaimKey> = BTreeSet::new();
    let mut pieces: Vec<(i64, i64, Option<Owner>, Option<usize>)> = Vec::new();
    let mut overlaps: Vec<Anomaly> = Vec::new();
    let mut open_overlaps: HashMap<(usize, usize), usize> = HashMap::new();
    let mut next_event = 0;

    for window in boundaries.windows(2) {
        let (from, to) = (window[0], window[1]);
        while next_event < events.len() && events[next_event].0 == from {
            let index = events[next_event].1;
            let key = claims[index].key;
            if claims[index].start == from {
                active.insert(key);
            } else {
                active.remove(&key);
            }
            next_event += 1;
        }

        let mut members = active.iter();
        let first = members.next().map(|key| key.4);
        let owner = first.map(|index| claims[index].owner);
        match pieces.last_mut() {
            Some(last) if last.1 == from && last.3 == first => last.1 = to,
            _ => pieces.push((from, to, owner, first)),
        }

        let Some(kept_index) = first.filter(|_| owner.and_then(Owner::claim_ref).is_some()) else {
            continue;
        };
        for key in members.take_while(|key| key.0 == 0) {
            let lost = key.4;
            let pair = (kept_index, lost);
            if let Some(&at_index) = open_overlaps.get(&pair)
                && let Anomaly::OverlappingRows {
                    end, duration_ms, ..
                } = &mut overlaps[at_index]
                && end.timestamp_millis() == from
            {
                *end = at(to);
                *duration_ms += to - from;
                continue;
            }
            let (Some(kept), Some(discarded)) = (
                claims[kept_index].owner.claim_ref(),
                claims[lost].owner.claim_ref(),
            ) else {
                continue;
            };
            open_overlaps.insert(pair, overlaps.len());
            overlaps.push(Anomaly::OverlappingRows {
                start: at(from),
                end: at(to),
                duration_ms: to - from,
                kept,
                discarded,
            });
        }
    }

    let pieces = pieces
        .into_iter()
        .filter(|(start, end, ..)| end > start)
        .map(|(start, end, owner, _)| (start, end, owner))
        .collect();
    (pieces, overlaps)
}

fn session_overlaps(sessions: &[LedgerSession]) -> Vec<Anomaly> {
    let mut found = Vec::new();
    for (i, first) in sessions.iter().enumerate() {
        for second in &sessions[i + 1..] {
            let start = first.start.max(second.start);
            let end = first.end.min(second.end);
            if end > start {
                found.push(Anomaly::OverlappingSessions {
                    start,
                    end,
                    duration_ms: (end - start).num_milliseconds(),
                    first: first.session_id,
                    second: second.session_id,
                });
            }
        }
    }
    found
}

fn segment_kind(owner: Option<Owner>, duration_ms: i64, gap_threshold_ms: i64) -> SegmentKind {
    match owner {
        None => SegmentKind::NotTracking,
        Some(Owner::Gap { session }) => SegmentKind::UnrecordedGap {
            session_id: session,
            long: duration_ms > gap_threshold_ms,
        },
        Some(Owner::Row {
            session,
            row,
            observation,
        }) => match (row, observation) {
            (RowRef::Activity(activity_id), _) => SegmentKind::Activity {
                session_id: session,
                activity_id,
            },
            (RowRef::Idle(idle_period_id), Observation::Idle(reason)) => SegmentKind::Idle {
                session_id: session,
                idle_period_id,
                reason,
            },
            (RowRef::Idle(idle_period_id), Observation::Activity) => SegmentKind::Idle {
                // Unreachable: idle rows always carry an idle observation.
                session_id: session,
                idle_period_id,
                reason: IdleReason::Inactivity,
            },
        },
        Some(Owner::Tail {
            session,
            row,
            observation,
        }) => SegmentKind::LiveTail {
            session_id: session,
            extends: row,
            observation,
        },
    }
}

pub(crate) fn add_segment(totals: &mut LedgerTotals, segment: &LedgerSegment) {
    let ms = segment.duration_ms;
    match segment.kind {
        SegmentKind::Activity { .. } => totals.observed.add(Observation::Activity, ms),
        SegmentKind::Idle { reason, .. } => totals.observed.add(Observation::Idle(reason), ms),
        SegmentKind::LiveTail { observation, .. } => totals.live_tail.add(observation, ms),
        SegmentKind::UnrecordedGap { long: true, .. } => totals.unrecorded_ms += ms,
        SegmentKind::UnrecordedGap { long: false, .. } => totals.short_gap_ms += ms,
        SegmentKind::NotTracking => totals.not_tracking_ms += ms,
    }
}

fn claim_observation(claims: &[Claim], claim: ClaimRef) -> Option<Observation> {
    claims
        .iter()
        .filter_map(|c| Some((c.owner.claim_ref()?, c.owner.observation()?)))
        .find(|(r, _)| *r == claim)
        .map(|(_, observation)| observation)
}

fn observed_span(segments: &[LedgerSegment]) -> Option<ObservedSpan> {
    let observed = |s: &&LedgerSegment| s.kind.observation().is_some();
    let first = segments.iter().find(observed)?;
    let last = segments.iter().rev().find(observed)?;
    let unobserved_ms = segments
        .iter()
        .filter(|s| s.start >= first.start && s.end <= last.end && s.kind.observation().is_none())
        .map(|s| s.duration_ms)
        .sum();
    Some(ObservedSpan {
        start: first.start,
        end: last.end,
        unobserved_ms,
    })
}

fn overlap_ms(a_start: i64, a_end: i64, b_start: i64, b_end: i64) -> i64 {
    (a_end.min(b_end) - a_start.max(b_start)).max(0)
}

fn kind_order(row: RowRef) -> u8 {
    match row {
        RowRef::Activity(_) => 0,
        RowRef::Idle(_) => 1,
    }
}

fn row_id(row: RowRef) -> i64 {
    match row {
        RowRef::Activity(id) => id.0,
        RowRef::Idle(id) => id.0,
    }
}

/// A stored millisecond timestamp as a UTC instant. Every value here comes from a valid
/// `DateTime`, so the fallback is never used.
fn at(ms: i64) -> DateTime<Utc> {
    DateTime::from_timestamp_millis(ms).unwrap_or(DateTime::<Utc>::MIN_UTC)
}
