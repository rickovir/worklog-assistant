//! The running session: its tail is shown, never final.
mod common;

use common::*;
use worklog_core::{
    ActivityId, IdleReason, LiveSegmentKind, LiveTail, SessionId, SessionStatus, TrackingSession,
};
use worklog_correlation::{Observation, RowRef, SegmentKind, reconcile};

fn running(heartbeat: &str) -> TrackingSession {
    let mut s = session(1, "2026-12-08T09:00:00Z", None, SessionStatus::Active);
    s.last_heartbeat_at = utc(heartbeat);
    s
}

fn live(kind: LiveSegmentKind, start: &str) -> LiveTail {
    LiveTail {
        session_id: SessionId(1),
        open_segment: Some((kind, utc(start))),
    }
}

#[test]
fn the_open_activity_is_extended_to_now_as_a_live_tail() {
    let day = utc_day("2026-12-08");
    let input = records(
        vec![running("2026-12-08T10:00:30Z")],
        vec![
            activity(1, 1, "2026-12-08T09:00:00Z", "2026-12-08T10:00:00Z"),
            activity(2, 1, "2026-12-08T10:00:00Z", "2026-12-08T10:00:30Z"),
        ],
        vec![],
    );
    let tail = live(LiveSegmentKind::Activity, "2026-12-08T10:00:00Z");
    let now = utc("2026-12-08T10:00:50Z");
    let ledger = checked(day, &input, Some(tail), now);
    assert!(ledger.sessions[0].live && !ledger.sessions[0].closed);
    assert_eq!(ledger.totals.active_ms(), HOUR + 30 * SEC);
    assert_eq!(ledger.totals.live_tail.activity_ms, 20 * SEC);
    let last = ledger
        .segments
        .iter()
        .rev()
        .find(|s| s.kind.observation().is_some())
        .expect("tail segment");
    assert_eq!(
        last.kind,
        SegmentKind::LiveTail {
            session_id: SessionId(1),
            extends: RowRef::Activity(ActivityId(2)),
            observation: Observation::Activity,
        }
    );
    assert_eq!(last.end, now);
    assert!(reconcile(&ledger, &dashboard(day, &input, Some(tail), now)).matches_exactly());
}

#[test]
fn an_open_idle_period_is_extended_with_its_reason() {
    let day = utc_day("2026-12-08");
    let input = records(
        vec![running("2026-12-08T10:10:00Z")],
        vec![activity(
            1,
            1,
            "2026-12-08T09:00:00Z",
            "2026-12-08T10:00:00Z",
        )],
        vec![idle(
            2,
            1,
            "2026-12-08T10:00:00Z",
            "2026-12-08T10:10:00Z",
            IdleReason::Locked,
        )],
    );
    let tail = live(LiveSegmentKind::Idle, "2026-12-08T10:00:00Z");
    let now = utc("2026-12-08T10:10:25Z");
    let ledger = checked(day, &input, Some(tail), now);
    assert_eq!(ledger.totals.live_tail.locked_ms, 25 * SEC);
    assert!(reconcile(&ledger, &dashboard(day, &input, Some(tail), now)).matches_exactly());
}

#[test]
fn without_an_open_segment_the_time_to_now_is_an_unrecorded_gap() {
    let day = utc_day("2026-12-08");
    let input = records(
        vec![running("2026-12-08T10:00:00Z")],
        vec![activity(
            1,
            1,
            "2026-12-08T09:00:00Z",
            "2026-12-08T10:00:00Z",
        )],
        vec![],
    );
    let tail = LiveTail {
        session_id: SessionId(1),
        open_segment: None,
    };
    let now = utc("2026-12-08T10:05:00Z");
    let ledger = checked(day, &input, Some(tail), now);
    assert_eq!(ledger.totals.unrecorded_ms, 5 * MIN);
    assert_eq!(ledger.totals.live_tail.total_ms(), 0);
    assert!(reconcile(&ledger, &dashboard(day, &input, Some(tail), now)).matches_exactly());
}

#[test]
fn an_open_segment_that_matches_no_row_is_not_extended() {
    let day = utc_day("2026-12-08");
    let input = records(
        vec![running("2026-12-08T10:00:00Z")],
        vec![activity(
            1,
            1,
            "2026-12-08T09:00:00Z",
            "2026-12-08T10:00:00Z",
        )],
        vec![],
    );
    // The tracker deleted the open row and has not written the next one yet.
    let tail = live(LiveSegmentKind::Activity, "2026-12-08T10:00:00Z");
    let now = utc("2026-12-08T10:00:40Z");
    let ledger = checked(day, &input, Some(tail), now);
    assert_eq!(ledger.totals.live_tail.total_ms(), 0);
    assert_eq!(ledger.totals.unrecorded_ms, 40 * SEC);
    assert!(reconcile(&ledger, &dashboard(day, &input, Some(tail), now)).matches_exactly());
}

#[test]
fn viewing_yesterday_while_tracking_through_midnight_clips_the_tail() {
    let mut s = session(1, "2026-12-08T23:00:00Z", None, SessionStatus::Active);
    s.last_heartbeat_at = utc("2026-12-08T23:50:00Z");
    let input = records(
        vec![s],
        vec![activity(
            1,
            1,
            "2026-12-08T23:00:00Z",
            "2026-12-08T23:50:00Z",
        )],
        vec![],
    );
    let tail = live(LiveSegmentKind::Activity, "2026-12-08T23:00:00Z");
    let now = utc("2026-12-09T00:20:00Z");
    let yesterday = utc_day("2026-12-08");
    let ledger = checked(yesterday, &input, Some(tail), now);
    assert_eq!(ledger.totals.live_tail.activity_ms, 10 * MIN);
    assert!(ledger.sessions[0].ends_after_day);
    assert!(reconcile(&ledger, &dashboard(yesterday, &input, Some(tail), now)).matches_exactly());
    let today = checked(utc_day("2026-12-09"), &input, Some(tail), now);
    assert_eq!(today.totals.live_tail.activity_ms, 20 * MIN);
}

#[test]
fn a_live_tail_for_a_session_that_is_not_active_is_ignored() {
    let day = utc_day("2026-12-08");
    let input = records(
        vec![stopped(1, "2026-12-08T09:00:00Z", "2026-12-08T10:00:00Z")],
        vec![activity(
            1,
            1,
            "2026-12-08T09:00:00Z",
            "2026-12-08T10:00:00Z",
        )],
        vec![],
    );
    let tail = live(LiveSegmentKind::Activity, "2026-12-08T09:00:00Z");
    let now = utc("2026-12-08T11:00:00Z");
    let ledger = checked(day, &input, Some(tail), now);
    assert!(!ledger.sessions[0].live);
    assert_eq!(ledger.totals.live_tail.total_ms(), 0);
    assert!(reconcile(&ledger, &dashboard(day, &input, Some(tail), now)).matches_exactly());
}
