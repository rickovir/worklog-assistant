//! Day boundaries: 23-, 24- and 25-hour days, a skipped midnight, half-hour DST.
mod common;

use std::collections::BTreeMap;

use chrono::{Datelike, NaiveDate, TimeDelta};
use chrono_tz::Tz;
use common::*;
use worklog_core::{
    Activity, ActivityId, DayRecords, DayWindow, IdlePeriod, IdlePeriodId, IdleReason, SessionId,
    SessionStatus, TrackingSession, local_day_bounds,
};
use worklog_correlation::reconcile;

/// One session from an hour before the day to an hour after it: activity until the
/// middle of the window, then locked idle.
fn whole_day_session(day: DayWindow) -> DayRecords {
    let start = ms(day.start) - HOUR;
    let end = ms(day.end) + HOUR;
    let middle = ms(day.start) + (ms(day.end) - ms(day.start)) / 2;
    records(
        vec![TrackingSession {
            id: SessionId(1),
            started_at: at_ms(start),
            ended_at: Some(at_ms(end)),
            last_heartbeat_at: at_ms(end),
            status: SessionStatus::Stopped,
        }],
        vec![Activity {
            id: ActivityId(1),
            session_id: SessionId(1),
            started_at: at_ms(start),
            ended_at: at_ms(middle),
            details: details("code.exe"),
        }],
        vec![IdlePeriod {
            id: IdlePeriodId(2),
            session_id: SessionId(1),
            started_at: at_ms(middle),
            ended_at: at_ms(end),
            reason: IdleReason::Locked,
        }],
    )
}

#[test]
fn berlin_dst_days_are_23_and_25_hours_and_fully_observed() {
    let berlin = chrono_tz::Europe::Berlin;
    for (d, hours) in [("2026-03-29", 23), ("2026-06-15", 24), ("2026-10-25", 25)] {
        let day = tz_day(d, &berlin);
        let input = whole_day_session(day);
        let ledger = checked(day, &input, None, day.end);
        assert_eq!(ledger.totals.window_ms, hours * HOUR, "{d}");
        assert_eq!(ledger.totals.observed_ms(), hours * HOUR, "{d}");
        assert_eq!(ledger.totals.unobserved_ms(), 0, "{d}");
        let summary = dashboard(day, &input, None, day.end);
        assert!(reconcile(&ledger, &summary).matches_exactly(), "{d}");
    }
}

#[test]
fn every_day_of_the_year_partitions_exactly_in_several_zones() {
    let zones: [Tz; 5] = [
        chrono_tz::Europe::Berlin,
        chrono_tz::America::Santiago,    // DST changes at local midnight
        chrono_tz::Australia::Lord_Howe, // 30-minute DST shift
        chrono_tz::Asia::Jakarta,        // no DST
        chrono_tz::Pacific::Chatham,     // +12:45 / +13:45
    ];
    let allowed = [
        23 * HOUR,
        23 * HOUR + 30 * MIN,
        24 * HOUR,
        24 * HOUR + 30 * MIN,
        25 * HOUR,
    ];
    for tz in zones {
        let mut lengths: BTreeMap<i64, u32> = BTreeMap::new();
        let mut date = NaiveDate::from_ymd_opt(2026, 1, 1).expect("date");
        while date.year() == 2026 {
            let day = local_day_bounds(date, &tz).expect("bounds");
            let input = whole_day_session(day);
            let ledger = checked(day, &input, None, day.end);
            let window = ledger.totals.window_ms;
            assert_eq!(window, (day.end - day.start).num_milliseconds());
            assert_eq!(ledger.totals.observed_ms(), window, "{tz} {date}");
            *lengths.entry(window).or_insert(0) += 1;
            date = date.succ_opt().expect("next date");
        }
        assert!(
            lengths.keys().all(|w| allowed.contains(w)),
            "{tz}: unexpected day lengths {lengths:?}"
        );
        let short = lengths.keys().filter(|w| **w < 24 * HOUR).count();
        let long = lengths.keys().filter(|w| **w > 24 * HOUR).count();
        if tz == chrono_tz::Asia::Jakarta {
            assert_eq!(lengths.len(), 1, "{tz} has no DST");
        } else {
            assert_eq!((short, long), (1, 1), "{tz}: {lengths:?}");
        }
    }
}

#[test]
fn a_skipped_local_midnight_starts_the_day_at_the_first_valid_time() {
    // Santiago springs forward at 24:00 on the first Saturday of September 2026, so
    // 2026-09-06 00:00 does not exist and that day has 23 hours.
    let tz = chrono_tz::America::Santiago;
    let day = tz_day("2026-09-06", &tz);
    assert_eq!(day.end - day.start, TimeDelta::hours(23));
    let ledger = checked(day, &whole_day_session(day), None, day.end);
    assert_eq!(ledger.segments.first().map(|s| s.start), Some(day.start));
    assert_eq!(ledger.totals.window_ms, 23 * HOUR);
}

#[test]
fn activity_across_the_repeated_hour_is_counted_once() {
    // Berlin falls back at 03:00 local on 2026-10-25: 02:00-03:00 happens twice.
    let berlin = chrono_tz::Europe::Berlin;
    let day = tz_day("2026-10-25", &berlin);
    let input = records(
        vec![stopped(1, "2026-10-24T23:30:00Z", "2026-10-25T02:30:00Z")],
        vec![activity(
            1,
            1,
            "2026-10-24T23:30:00Z",
            "2026-10-25T02:30:00Z",
        )],
        vec![],
    );
    let ledger = checked(day, &input, None, day.end);
    // 01:30 CEST to 03:30 CET is three real hours.
    assert_eq!(ledger.totals.active_ms(), 3 * HOUR);
}
