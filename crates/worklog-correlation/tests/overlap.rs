//! Overlapping rows and sessions, and clock changes.
mod common;

use common::*;
use worklog_core::{
    ActivityId, IdlePeriodId, IdleReason, LiveSegmentKind, LiveTail, SessionId, SessionStatus,
};
use worklog_correlation::{Agreement, Anomaly, ClaimRef, Metric, RowRef, reconcile};

fn claim(session: i64, row: RowRef) -> ClaimRef {
    ClaimRef {
        session_id: SessionId(session),
        row,
        live_tail: false,
    }
}

#[test]
fn a_session_started_after_the_clock_went_back_overlaps_the_previous_one() {
    let day = utc_day("2026-12-08");
    // Session 2 was started after the clock had been set back 30 minutes.
    let input = records(
        vec![
            stopped(1, "2026-12-08T10:00:00Z", "2026-12-08T11:00:00Z"),
            stopped(2, "2026-12-08T10:30:00Z", "2026-12-08T11:30:00Z"),
        ],
        vec![
            activity(1, 1, "2026-12-08T10:00:00Z", "2026-12-08T11:00:00Z"),
            activity(2, 2, "2026-12-08T10:30:00Z", "2026-12-08T11:30:00Z"),
        ],
        vec![],
    );
    let ledger = checked(day, &input, None, day.end);
    assert_eq!(ledger.totals.active_ms(), 90 * MIN, "each instant once");
    assert_eq!(ledger.totals.overlap_discarded.activity_ms, 30 * MIN);
    assert_eq!(owned_by(&ledger, RowRef::Activity(ActivityId(1))), 60 * MIN);
    assert_eq!(owned_by(&ledger, RowRef::Activity(ActivityId(2))), 30 * MIN);
    assert_eq!(
        ledger.anomalies,
        vec![
            Anomaly::OverlappingRows {
                start: utc("2026-12-08T10:30:00Z"),
                end: utc("2026-12-08T11:00:00Z"),
                duration_ms: 30 * MIN,
                kept: claim(1, RowRef::Activity(ActivityId(1))),
                discarded: claim(2, RowRef::Activity(ActivityId(2))),
            },
            Anomaly::OverlappingSessions {
                start: utc("2026-12-08T10:30:00Z"),
                end: utc("2026-12-08T11:00:00Z"),
                duration_ms: 30 * MIN,
                first: SessionId(1),
                second: SessionId(2),
            },
        ]
    );

    // The dashboard sums both rows; the ledger explains the difference exactly.
    let summary = dashboard(day, &input, None, day.end);
    assert_eq!(summary.active_ms, 120 * MIN);
    let result = reconcile(&ledger, &summary);
    assert!(result.is_explained() && !result.matches_exactly());
    let active = result
        .metrics
        .iter()
        .find(|m| m.metric == Metric::Active)
        .expect("active metric");
    assert_eq!(active.agreement, Agreement::DashboardCountsOverlapTwice);
}

#[test]
fn overlapping_rows_in_one_session_are_counted_once() {
    let day = utc_day("2026-12-08");
    let input = records(
        vec![stopped(1, "2026-12-08T09:00:00Z", "2026-12-08T10:00:00Z")],
        vec![
            activity(1, 1, "2026-12-08T09:00:00Z", "2026-12-08T09:40:00Z"),
            activity(2, 1, "2026-12-08T09:20:00Z", "2026-12-08T10:00:00Z"),
        ],
        vec![],
    );
    let ledger = checked(day, &input, None, day.end);
    assert_eq!(ledger.totals.active_ms(), HOUR);
    assert_eq!(ledger.totals.overlap_discarded.activity_ms, 20 * MIN);
    assert!(reconcile(&ledger, &dashboard(day, &input, None, day.end)).is_explained());
}

#[test]
fn equal_starts_go_to_activity_then_idle_then_the_lower_id() {
    let day = utc_day("2026-12-08");
    let input = records(
        vec![stopped(1, "2026-12-08T09:00:00Z", "2026-12-08T10:00:00Z")],
        vec![
            activity(5, 1, "2026-12-08T09:00:00Z", "2026-12-08T09:30:00Z"),
            activity(4, 1, "2026-12-08T09:00:00Z", "2026-12-08T09:10:00Z"),
        ],
        vec![idle(
            1,
            1,
            "2026-12-08T09:00:00Z",
            "2026-12-08T10:00:00Z",
            IdleReason::Inactivity,
        )],
    );
    let ledger = checked(day, &input, None, day.end);
    assert_eq!(owned_by(&ledger, RowRef::Activity(ActivityId(4))), 10 * MIN);
    assert_eq!(owned_by(&ledger, RowRef::Activity(ActivityId(5))), 20 * MIN);
    assert_eq!(owned_by(&ledger, RowRef::Idle(IdlePeriodId(1))), 30 * MIN);
    assert_eq!(ledger.totals.observed_ms(), HOUR);
    assert_eq!(
        ledger.totals.overlap_discarded.total_ms(),
        10 * MIN + 30 * MIN
    );
}

#[test]
fn a_discarded_claim_spanning_two_owners_is_reported_per_owner() {
    let day = utc_day("2026-12-08");
    let input = records(
        vec![
            stopped(1, "2026-12-08T09:00:00Z", "2026-12-08T10:00:00Z"),
            stopped(2, "2026-12-08T09:10:00Z", "2026-12-08T09:50:00Z"),
        ],
        vec![
            activity(1, 1, "2026-12-08T09:00:00Z", "2026-12-08T09:30:00Z"),
            activity(3, 2, "2026-12-08T09:10:00Z", "2026-12-08T09:50:00Z"),
        ],
        vec![idle(
            2,
            1,
            "2026-12-08T09:30:00Z",
            "2026-12-08T10:00:00Z",
            IdleReason::Locked,
        )],
    );
    let ledger = checked(day, &input, None, day.end);
    let discarded: Vec<_> = ledger
        .anomalies
        .iter()
        .filter_map(|a| match a {
            Anomaly::OverlappingRows {
                kept, duration_ms, ..
            } => Some((kept.row, *duration_ms)),
            _ => None,
        })
        .collect();
    assert_eq!(
        discarded,
        vec![
            (RowRef::Activity(ActivityId(1)), 20 * MIN),
            // Activity 3 started (09:10) before idle 2 (09:30), so it keeps 09:30-09:50.
            (RowRef::Activity(ActivityId(3)), 20 * MIN)
        ]
    );
    assert_eq!(ledger.totals.observed_ms(), HOUR);
    assert_eq!(ledger.totals.overlap_discarded.activity_ms, 20 * MIN);
    assert_eq!(ledger.totals.overlap_discarded.locked_ms, 20 * MIN);
    assert_eq!(owned_by(&ledger, RowRef::Idle(IdlePeriodId(2))), 10 * MIN);
}

#[test]
fn a_session_whose_stop_time_is_before_its_start_has_no_time() {
    // The clock went back during the session and Stop recorded the earlier time.
    let day = utc_day("2026-12-08");
    let input = records(
        vec![stopped(1, "2026-12-08T10:00:00Z", "2026-12-08T09:50:00Z")],
        vec![activity(
            1,
            1,
            "2026-12-08T10:00:00Z",
            "2026-12-08T10:05:00Z",
        )],
        vec![],
    );
    let ledger = checked(day, &input, None, day.end);
    assert_eq!(ledger.totals.session_count, 1);
    assert_eq!(ledger.totals.observed_ms(), 0);
    assert_eq!(ledger.totals.not_tracking_ms, 24 * HOUR);
    assert!(matches!(
        ledger.anomalies[..],
        [Anomaly::RowOutsideSession { outside_ms, .. }] if outside_ms == 5 * MIN
    ));
    assert!(reconcile(&ledger, &dashboard(day, &input, None, day.end)).matches_exactly());
}

#[test]
fn the_live_session_never_ends_before_its_heartbeat_when_the_clock_goes_back() {
    let day = utc_day("2026-12-08");
    let mut s = session(1, "2026-12-08T09:00:00Z", None, SessionStatus::Active);
    s.last_heartbeat_at = utc("2026-12-08T10:00:00Z");
    let input = records(
        vec![s],
        vec![activity(
            1,
            1,
            "2026-12-08T09:00:00Z",
            "2026-12-08T10:00:00Z",
        )],
        vec![],
    );
    let live = LiveTail {
        session_id: SessionId(1),
        open_segment: Some((LiveSegmentKind::Activity, utc("2026-12-08T09:00:00Z"))),
    };
    let now = utc("2026-12-08T09:45:00Z"); // the clock is now behind the last heartbeat
    let ledger = checked(day, &input, Some(live), now);
    assert_eq!(ledger.sessions[0].end, utc("2026-12-08T10:00:00Z"));
    assert_eq!(ledger.totals.active_ms(), HOUR);
    assert_eq!(ledger.totals.live_tail.total_ms(), 0);
    assert!(reconcile(&ledger, &dashboard(day, &input, Some(live), now)).matches_exactly());
}
