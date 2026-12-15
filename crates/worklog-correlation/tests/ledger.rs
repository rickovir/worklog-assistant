//! Ledger semantics on hand-written days.
mod common;

use common::*;
use worklog_core::{ActivityId, IdlePeriodId, IdleReason, SessionId, SessionStatus};
use worklog_correlation::{Anomaly, Observation, RowRef, SegmentKind, reconcile};

#[test]
fn a_day_without_sessions_is_one_not_tracking_segment() {
    let day = utc_day("2026-12-08");
    let ledger = checked(day, &records(vec![], vec![], vec![]), None, day.end);
    assert_eq!(ledger.segments.len(), 1);
    assert_eq!(ledger.segments[0].kind, SegmentKind::NotTracking);
    assert_eq!(ledger.totals.window_ms, 24 * HOUR);
    assert_eq!(ledger.totals.not_tracking_ms, 24 * HOUR);
    assert_eq!(ledger.observed_span, None);
    assert!(ledger.anomalies.is_empty());
}

#[test]
fn every_kind_of_time_is_accounted_exactly() {
    let day = utc_day("2026-12-08");
    let input = records(
        vec![stopped(1, "2026-12-08T09:00:00Z", "2026-12-08T12:00:05Z")],
        vec![
            activity(1, 1, "2026-12-08T09:00:00Z", "2026-12-08T10:00:00Z"),
            // A 3 s hole between polls: a short gap.
            activity(2, 1, "2026-12-08T10:00:03Z", "2026-12-08T10:30:00Z"),
            // 20 min of sleep: a long gap.
            activity(4, 1, "2026-12-08T11:20:00Z", "2026-12-08T12:00:00Z"),
        ],
        vec![idle(
            3,
            1,
            "2026-12-08T10:30:00Z",
            "2026-12-08T11:00:00Z",
            IdleReason::Locked,
        )],
    );
    let ledger = checked(day, &input, None, day.end);
    let t = ledger.totals;
    assert_eq!(
        t.observed.activity_ms,
        60 * MIN + (30 * MIN - 3 * SEC) + 40 * MIN
    );
    assert_eq!(t.observed.locked_ms, 30 * MIN);
    assert_eq!(t.observed.inactivity_ms, 0);
    assert_eq!(t.short_gap_ms, 3 * SEC + 5 * SEC);
    assert_eq!(t.unrecorded_ms, 20 * MIN);
    assert_eq!(t.not_tracking_ms, 24 * HOUR - (3 * HOUR + 5 * SEC));
    assert_eq!(t.session_count, 1);

    let s1 = SessionId(1);
    let kinds: Vec<_> = ledger.segments.iter().map(|s| s.kind).collect();
    assert_eq!(
        kinds,
        vec![
            SegmentKind::NotTracking,
            SegmentKind::Activity {
                session_id: s1,
                activity_id: ActivityId(1)
            },
            SegmentKind::UnrecordedGap {
                session_id: s1,
                long: false
            },
            SegmentKind::Activity {
                session_id: s1,
                activity_id: ActivityId(2)
            },
            SegmentKind::Idle {
                session_id: s1,
                idle_period_id: IdlePeriodId(3),
                reason: IdleReason::Locked
            },
            SegmentKind::UnrecordedGap {
                session_id: s1,
                long: true
            },
            SegmentKind::Activity {
                session_id: s1,
                activity_id: ActivityId(4)
            },
            SegmentKind::UnrecordedGap {
                session_id: s1,
                long: false
            },
            SegmentKind::NotTracking,
        ]
    );
    let span = ledger.observed_span.expect("observed");
    assert_eq!(span.start, utc("2026-12-08T09:00:00Z"));
    assert_eq!(span.end, utc("2026-12-08T12:00:00Z"));
    assert_eq!(span.unobserved_ms, 3 * SEC + 20 * MIN);
    assert!(reconcile(&ledger, &dashboard(day, &input, None, day.end)).matches_exactly());
}

#[test]
fn a_gap_exactly_at_the_threshold_is_short() {
    let day = utc_day("2026-12-08");
    let input = records(
        vec![stopped(1, "2026-12-08T09:00:00Z", "2026-12-08T09:10:10Z")],
        vec![
            activity(1, 1, "2026-12-08T09:00:00Z", "2026-12-08T09:05:00Z"),
            activity(2, 1, "2026-12-08T09:05:10Z", "2026-12-08T09:10:00Z"),
        ],
        vec![],
    );
    let ledger = checked(day, &input, None, day.end);
    assert_eq!(ledger.totals.unrecorded_ms, 0);
    assert_eq!(ledger.totals.short_gap_ms, 20 * SEC);
    assert_eq!(dashboard(day, &input, None, day.end).unrecorded_ms, 0);
}

#[test]
fn idle_time_stays_visible_with_its_reason() {
    let day = utc_day("2026-12-08");
    let input = records(
        vec![stopped(1, "2026-12-08T13:00:00Z", "2026-12-08T15:00:00Z")],
        vec![],
        vec![
            idle(
                1,
                1,
                "2026-12-08T13:00:00Z",
                "2026-12-08T14:00:00Z",
                IdleReason::Inactivity,
            ),
            idle(
                2,
                1,
                "2026-12-08T14:00:00Z",
                "2026-12-08T15:00:00Z",
                IdleReason::Locked,
            ),
        ],
    );
    let ledger = checked(day, &input, None, day.end);
    let idle_segments: Vec<_> = ledger
        .segments
        .iter()
        .filter_map(|s| match s.kind.observation() {
            Some(Observation::Idle(reason)) => Some((reason, s.duration_ms)),
            _ => None,
        })
        .collect();
    assert_eq!(
        idle_segments,
        vec![(IdleReason::Inactivity, HOUR), (IdleReason::Locked, HOUR)]
    );
    assert_eq!(ledger.totals.idle_ms(), 2 * HOUR);
    assert_eq!(ledger.totals.observed_ms(), 2 * HOUR);
    assert_eq!(ledger.totals.active_ms(), 0);
    let span = ledger.observed_span.expect("idle is observed time");
    assert_eq!(span.unobserved_ms, 0);
}

#[test]
fn a_session_crossing_midnight_is_split_and_adds_up() {
    let input = records(
        vec![stopped(1, "2026-12-08T22:00:00Z", "2026-12-09T02:00:00Z")],
        vec![activity(
            1,
            1,
            "2026-12-08T22:00:00Z",
            "2026-12-09T01:00:00Z",
        )],
        vec![idle(
            2,
            1,
            "2026-12-09T01:00:00Z",
            "2026-12-09T02:00:00Z",
            IdleReason::Inactivity,
        )],
    );
    let (d1, d2) = (utc_day("2026-12-08"), utc_day("2026-12-09"));
    let first = checked(d1, &input, None, d1.end);
    let second = checked(d2, &input, None, d2.end);
    assert_eq!(first.totals.active_ms(), 2 * HOUR);
    assert_eq!(second.totals.active_ms(), HOUR);
    assert_eq!(second.totals.idle_ms(), HOUR);
    assert!(first.sessions[0].ends_after_day && !first.sessions[0].starts_before_day);
    assert!(second.sessions[0].starts_before_day && !second.sessions[0].ends_after_day);
    assert_eq!(
        first.totals.observed_ms() + second.totals.observed_ms(),
        4 * HOUR,
        "the session is counted once across both days"
    );
    assert_eq!(owned_by(&first, RowRef::Activity(ActivityId(1))), 2 * HOUR);
    assert_eq!(owned_by(&second, RowRef::Activity(ActivityId(1))), HOUR);
}

#[test]
fn an_interrupted_session_ends_at_its_heartbeat() {
    let day = utc_day("2026-12-08");
    let s = session(
        1,
        "2026-12-08T09:00:00Z",
        Some("2026-12-08T10:00:00Z"),
        SessionStatus::Interrupted,
    );
    // A row written past the session end is not counted, as on the dashboard.
    let input = records(
        vec![s],
        vec![activity(
            1,
            1,
            "2026-12-08T09:00:00Z",
            "2026-12-08T10:00:30Z",
        )],
        vec![],
    );
    let ledger = checked(day, &input, None, day.end);
    assert_eq!(ledger.totals.active_ms(), HOUR);
    assert_eq!(ledger.totals.interrupted_count, 1);
    assert!(ledger.sessions[0].closed);
    assert_eq!(
        ledger.anomalies,
        vec![Anomaly::RowOutsideSession {
            session_id: SessionId(1),
            row: RowRef::Activity(ActivityId(1)),
            outside_ms: 30 * SEC,
        }]
    );
    assert!(reconcile(&ledger, &dashboard(day, &input, None, day.end)).matches_exactly());
}

#[test]
fn an_active_session_of_another_process_ends_at_its_heartbeat_and_is_not_closed() {
    let day = utc_day("2026-12-08");
    let mut s = session(1, "2026-12-08T09:00:00Z", None, SessionStatus::Active);
    s.last_heartbeat_at = utc("2026-12-08T09:30:00Z");
    let input = records(
        vec![s],
        vec![activity(
            1,
            1,
            "2026-12-08T09:00:00Z",
            "2026-12-08T09:30:00Z",
        )],
        vec![],
    );
    let now = utc("2026-12-08T12:00:00Z");
    let ledger = checked(day, &input, None, now);
    let session = ledger.sessions[0];
    assert!(!session.live && !session.closed);
    assert_eq!(session.end, utc("2026-12-08T09:30:00Z"));
    assert_eq!(ledger.totals.live_tail.total_ms(), 0);
    assert!(reconcile(&ledger, &dashboard(day, &input, None, now)).matches_exactly());
}

#[test]
fn rows_without_a_session_and_inverted_rows_are_reported_not_counted() {
    let day = utc_day("2026-12-08");
    let input = records(
        vec![stopped(1, "2026-12-08T09:00:00Z", "2026-12-08T10:00:00Z")],
        vec![
            activity(1, 1, "2026-12-08T09:30:00Z", "2026-12-08T09:00:00Z"),
            activity(2, 7, "2026-12-08T09:00:00Z", "2026-12-08T09:10:00Z"),
            activity(3, 1, "2026-12-08T09:40:00Z", "2026-12-08T09:40:00Z"),
        ],
        vec![],
    );
    let ledger = checked(day, &input, None, day.end);
    assert_eq!(ledger.totals.active_ms(), 0);
    assert_eq!(ledger.totals.unrecorded_ms, HOUR);
    assert_eq!(
        ledger.anomalies,
        vec![
            Anomaly::RowWithoutSession {
                session_id: SessionId(7),
                row: RowRef::Activity(ActivityId(2)),
            },
            Anomaly::InvertedRow {
                session_id: SessionId(1),
                row: RowRef::Activity(ActivityId(1)),
            },
        ]
    );
    assert!(reconcile(&ledger, &dashboard(day, &input, None, day.end)).matches_exactly());
}

#[test]
fn a_session_outside_the_day_contributes_nothing() {
    let day = utc_day("2026-12-08");
    let input = records(
        vec![stopped(1, "2026-12-07T09:00:00Z", "2026-12-07T10:00:00Z")],
        vec![activity(
            1,
            1,
            "2026-12-07T09:00:00Z",
            "2026-12-07T10:00:00Z",
        )],
        vec![],
    );
    let ledger = checked(day, &input, None, day.end);
    assert_eq!(ledger.totals.session_count, 0);
    assert_eq!(ledger.totals.not_tracking_ms, 24 * HOUR);
    assert!(ledger.anomalies.is_empty());
}

#[test]
fn the_ledger_serialises_with_camel_case_tags() {
    let day = utc_day("2026-12-08");
    let input = records(
        vec![stopped(1, "2026-12-08T09:00:00Z", "2026-12-08T09:01:00Z")],
        vec![],
        vec![idle(
            1,
            1,
            "2026-12-08T09:00:00Z",
            "2026-12-08T09:01:00Z",
            IdleReason::Locked,
        )],
    );
    let json = serde_json::to_value(ledger(day, &input)).expect("serialises");
    assert_eq!(json["segments"][1]["kind"]["kind"], "idle");
    assert_eq!(json["segments"][1]["kind"]["idlePeriodId"], 1);
    assert_eq!(json["segments"][1]["kind"]["reason"], "locked");
    assert_eq!(json["totals"]["observed"]["lockedMs"], 60_000);
}
