//! Timing of large days. Ignored by default; run with
//! `cargo test --release -p worklog-correlation --test performance -- --ignored --nocapture`.
mod common;

use std::time::{Duration, Instant};

use common::*;
use worklog_core::{
    Activity, ActivityId, DayRecords, IdlePeriod, IdlePeriodId, IdleReason, SessionId,
    SessionStatus, TrackingSession,
};
use worklog_correlation::build_day_ledger;

/// `rows` rows packed into the UTC day 2026-12-08 across `sessions` sessions, every
/// tenth row idle, with short holes between polls. With `overlap`, every session starts
/// a quarter of its length before the previous one ended.
fn dense_day(rows: usize, sessions: usize, overlap: bool) -> DayRecords {
    let day = utc_day("2026-12-08");
    let per_session = rows / sessions;
    let session_len = (ms(day.end) - ms(day.start)) / i64::try_from(sessions).expect("fits");
    let mut rng = Lcg::new(7);
    let mut out = DayRecords::default();
    let mut id = 0;
    for s in 0..sessions {
        let s_id = SessionId(i64::try_from(s).expect("fits") + 1);
        let mut start = ms(day.start) + session_len * i64::try_from(s).expect("fits");
        if overlap && s > 0 {
            start -= session_len / 4;
        }
        let row_len = session_len / i64::try_from(per_session).expect("fits");
        let mut t = start;
        for r in 0..per_session {
            id += 1;
            let end = t + row_len - rng.range(0, row_len / 4 + 1);
            if r % 10 == 9 {
                out.idle_periods.push(IdlePeriod {
                    id: IdlePeriodId(id),
                    session_id: s_id,
                    started_at: at_ms(t),
                    ended_at: at_ms(end),
                    reason: IdleReason::Inactivity,
                });
            } else {
                out.activities.push(Activity {
                    id: ActivityId(id),
                    session_id: s_id,
                    started_at: at_ms(t),
                    ended_at: at_ms(end),
                    details: details("code.exe"),
                });
            }
            t += row_len;
        }
        out.sessions.push(TrackingSession {
            id: s_id,
            started_at: at_ms(start),
            ended_at: Some(at_ms(t)),
            last_heartbeat_at: at_ms(t),
            status: SessionStatus::Stopped,
        });
    }
    out
}

fn time_day(label: &str, input: &DayRecords) -> Duration {
    let day = utc_day("2026-12-08");
    let rows = input.activities.len() + input.idle_periods.len();
    let runs = 20;
    let started = Instant::now();
    let mut segments = 0;
    let mut anomalies = 0;
    for _ in 0..runs {
        let ledger = build_day_ledger(day, input, GAP, None, day.end);
        segments = ledger.segments.len();
        anomalies = ledger.anomalies.len();
    }
    let per_run = started.elapsed() / runs;
    println!(
        "{label}: {} sessions, {rows} rows -> {segments} segments, {anomalies} anomalies: \
         {per_run:?} per ledger",
        input.sessions.len()
    );
    per_run
}

#[test]
#[ignore = "timing; run explicitly in release"]
fn large_days_are_fast() {
    let typical = time_day("5,000 rows", &dense_day(5_000, 4, false));
    let switching = time_day(
        "50,000 rows (a switch every 1.7 s)",
        &dense_day(50_000, 10, false),
    );
    let overlapping = time_day(
        "5,000 rows, overlapping sessions",
        &dense_day(5_000, 8, true),
    );
    assert!(typical < Duration::from_millis(200), "{typical:?}");
    assert!(switching < Duration::from_secs(2), "{switching:?}");
    assert!(overlapping < Duration::from_millis(500), "{overlapping:?}");
}
