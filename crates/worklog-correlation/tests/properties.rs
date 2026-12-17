//! Seeded random days: invariants, conservation, order independence and agreement with
//! the dashboard.
mod common;

use chrono::TimeDelta;
use common::*;
use worklog_core::{DayRecords, DayWindow, LiveSegmentKind, LiveTail, SessionStatus};
use worklog_correlation::{Agreement, Anomaly, DayLedger, Metric, reconcile};

const SEEDS: u64 = 300;

fn days() -> Vec<DayWindow> {
    vec![
        utc_day("2026-12-08"),
        tz_day("2026-03-29", &chrono_tz::Europe::Berlin),
        tz_day("2026-10-25", &chrono_tz::Europe::Berlin),
        tz_day("2026-04-05", &chrono_tz::Australia::Lord_Howe),
    ]
}

const OVERLAPPING: Shape = Shape {
    sessions: 5,
    rows_per_session: 30,
    cross_session_overlap: 35,
    within_session_overlap: 10,
};

/// Every millisecond a row claims within its session and the day is either owned or
/// discarded as overlap: nothing is lost and nothing is invented.
fn assert_conserved(day: DayWindow, input: &DayRecords, ledger: &DayLedger) {
    let mut claimed = 0;
    let rows = input
        .activities
        .iter()
        .map(|a| (a.session_id, a.started_at, a.ended_at))
        .chain(
            input
                .idle_periods
                .iter()
                .map(|i| (i.session_id, i.started_at, i.ended_at)),
        );
    for (session, start, end) in rows {
        let Some(span) = ledger.sessions.iter().find(|s| s.session_id == session) else {
            continue;
        };
        let from = start.max(span.start).max(day.start);
        let to = end.min(span.end).min(day.end);
        claimed += (to - from).num_milliseconds().max(0);
    }
    let t = ledger.totals;
    assert_eq!(claimed, t.observed_ms() + t.overlap_discarded.total_ms());
}

#[test]
fn clean_random_days_match_the_dashboard_exactly() {
    for seed in 0..SEEDS {
        let mut rng = Lcg::new(seed);
        for day in days() {
            let input = random_day(&mut rng, day, Shape::CLEAN);
            let ledger = checked(day, &input, None, day.end);
            assert!(
                ledger.anomalies.is_empty(),
                "seed {seed}: {:?}",
                ledger.anomalies
            );
            assert_conserved(day, &input, &ledger);
            let result = reconcile(&ledger, &dashboard(day, &input, None, day.end));
            assert!(result.matches_exactly(), "seed {seed} {day:?}: {result:?}");
        }
    }
}

#[test]
fn overlapping_random_days_count_each_instant_once_and_explain_the_dashboard() {
    let mut days_with_overlap = 0_u64;
    for seed in 0..SEEDS {
        let mut rng = Lcg::new(seed ^ 0x5eed);
        for day in days() {
            let input = random_day(&mut rng, day, OVERLAPPING);
            let ledger = checked(day, &input, None, day.end);
            assert_conserved(day, &input, &ledger);
            if ledger
                .anomalies
                .iter()
                .any(|a| matches!(a, Anomaly::OverlappingRows { .. }))
            {
                days_with_overlap += 1;
            }
            let result = reconcile(&ledger, &dashboard(day, &input, None, day.end));
            for metric in &result.metrics {
                match metric.metric {
                    Metric::Active | Metric::Inactivity | Metric::Locked | Metric::Tracked => {
                        assert!(
                            matches!(
                                metric.agreement,
                                Agreement::Matches | Agreement::DashboardCountsOverlapTwice
                            ),
                            "seed {seed}: {metric:?}"
                        );
                    }
                    _ => assert_ne!(
                        metric.agreement,
                        Agreement::Unexplained,
                        "seed {seed}: {metric:?}"
                    ),
                }
            }
        }
    }
    assert!(
        days_with_overlap > SEEDS,
        "the generator produced overlaps on {days_with_overlap} days"
    );
}

#[test]
fn the_result_does_not_depend_on_input_order() {
    for seed in 0..SEEDS {
        let mut rng = Lcg::new(seed ^ 0x0de7);
        for day in days() {
            let input = random_day(&mut rng, day, OVERLAPPING);
            let expected = ledger(day, &input);
            for _ in 0..3 {
                let reordered = shuffled(&mut rng, &input);
                assert_eq!(ledger(day, &reordered), expected, "seed {seed}");
            }
            let json = serde_json::to_string(&expected).expect("json");
            let again =
                serde_json::to_string(&ledger(day, &shuffled(&mut rng, &input))).expect("json");
            assert_eq!(json, again, "seed {seed}: the serialised form is stable");
        }
    }
}

#[test]
fn random_live_days_match_the_dashboard() {
    for seed in 0..SEEDS {
        let mut rng = Lcg::new(seed ^ 0x11fe);
        let day = utc_day("2026-12-08");
        let mut input = random_day(&mut rng, day, Shape::CLEAN);
        let Some(last) = input.sessions.last_mut() else {
            continue;
        };
        // The last session becomes the running one, open on its last row.
        let id = last.id;
        last.status = SessionStatus::Active;
        last.ended_at = None;
        let heartbeat = last.last_heartbeat_at;
        let open = input
            .activities
            .iter()
            .filter(|a| a.session_id == id)
            .map(|a| (a.ended_at, LiveSegmentKind::Activity, a.started_at))
            .chain(
                input
                    .idle_periods
                    .iter()
                    .filter(|i| i.session_id == id)
                    .map(|i| (i.ended_at, LiveSegmentKind::Idle, i.started_at)),
            )
            .max_by_key(|(end, ..)| *end);
        let live = LiveTail {
            session_id: id,
            open_segment: open.map(|(_, kind, start)| (kind, start)),
        };
        let now = heartbeat + TimeDelta::milliseconds(rng.range(0, 30 * SEC));
        let ledger = checked(day, &input, Some(live), now);
        let result = reconcile(&ledger, &dashboard(day, &input, Some(live), now));
        assert!(result.matches_exactly(), "seed {seed}: {result:?}");
    }
}
