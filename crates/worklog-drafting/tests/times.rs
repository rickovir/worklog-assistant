//! Durations, starts and offsets come from the entries (proposal §5, "Time").
#![expect(clippy::unwrap_used, reason = "tests")]

mod common;

use chrono::{FixedOffset, NaiveDate, TimeDelta, TimeZone, Utc};
use common::*;
use worklog_core::local_day_bounds;
use worklog_correlation::{ActivityCategory, UnobservedRange};
use worklog_drafting::{Draft, DraftSource};
use worklog_exporter::{DateRange, ExportOptions, document_with_offsets_from_store, v1};
use worklog_storage::{EntryFields, ReviewDay, SqliteStore};

const H: i64 = 60 * MIN;

/// All entries on DEMO-12.
fn one_ticket(source: &DraftSource) -> Draft {
    let ids: Vec<i64> = source.entry_ids().collect();
    let draft = Draft::from_plan(source, &plan(vec![line(&ids, "DEMO-12", "Work")], &[]));
    assert_each_once(source, &draft);
    draft
}

#[test]
fn a_row_sums_active_idle_and_added_time_and_shows_each() {
    let source = source(vec![vec![
        entry(1, "2026-01-05T02:02:00Z", H, 10 * MIN, 0),
        entry(2, "2026-01-05T05:00:00Z", 0, 0, 25 * MIN),
    ]]);
    let row = &one_ticket(&source).rows[0];
    assert_eq!(
        (row.active_ms, row.idle_ms, row.added_ms),
        (H, 10 * MIN, 25 * MIN)
    );
    assert_eq!(row.seconds, 95 * 60);
    assert_eq!(row.started, "2026-01-05T09:02:00.000+0700");
}

#[test]
fn rounding_happens_once_per_row_to_the_nearest_minute() {
    let seconds = |parts: &[i64]| {
        let entries = parts
            .iter()
            .zip(1..)
            .map(|(&ms, id)| entry(id, &format!("2026-01-05T{id:02}:00:00Z"), ms, 0, 0))
            .collect();
        let row = one_ticket(&source(vec![entries])).rows[0].clone();
        assert_eq!(row.can_post(), row.seconds >= 60);
        row.seconds
    };
    assert_eq!(seconds(&[H + 29_999]), 3600);
    assert_eq!(seconds(&[H + 30_000]), 3660);
    // Three times 20 s over: once gives a minute, per entry would give none.
    assert_eq!(seconds(&[MIN + 20 * SEC; 3]), 240);
    // Three times 40 s over: once gives 2, per entry would give 3.
    assert_eq!(seconds(&[MIN + 40 * SEC; 3]), 300);
    // Under a minute after rounding: shown, not postable.
    assert_eq!(seconds(&[29_999]), 0);
    assert_eq!(seconds(&[30_000]), 60);
    assert_eq!(seconds(&[15_000, 15_000]), 60);
}

#[test]
fn the_earliest_entry_gives_the_start_and_its_own_offset() {
    let document = document(
        "2026-01-05",
        vec![vec![
            entry(1, "2026-01-05T08:00:00Z", H, 0, 0),
            entry(2, "2026-01-05T04:32:01.250Z", H, 0, 0),
        ]],
    );
    // Entry 2 was decided in another zone than the one you are in now.
    let offsets = [
        (1, hours(7)),
        (2, FixedOffset::west_opt(3 * 3600 + 1800).unwrap()),
    ]
    .into();
    let source = DraftSource::new(&document, &offsets, tickets()).unwrap();
    assert_eq!(
        one_ticket(&source).rows[0].started,
        "2026-01-05T01:02:01.250-0330"
    );
}

#[test]
fn the_footer_compares_approved_time_with_time_to_post() {
    let mut document = document(
        "2026-01-05",
        vec![
            vec![
                entry(1, "2026-01-05T02:00:00Z", H + 20 * SEC, 0, 0).keys(&["DEMO-12"]),
                entry(2, "2026-01-05T04:00:00Z", 10 * SEC, 0, 0).keys(&["DEMO-13"]),
                entry(3, "2026-01-05T05:00:00Z", 0, 0, 30 * MIN),
            ],
            vec![],
        ],
    );
    document.days[1]
        .entries
        .as_mut()
        .unwrap()
        .summary
        .draft_count = 2;
    let source = DraftSource::new(&document, &offsets(&document, hours(7)), tickets()).unwrap();
    let mut draft = Draft::without_claude(&source);

    let days = source.day_totals(&draft.rows);
    assert_eq!(days.len(), 2, "every day of the range");
    assert_eq!(days[0].approved_ms, H + 30 * MIN + 30 * SEC);
    // DEMO-13 is too short to post and entry 3 has no ticket: both show as missing.
    assert_eq!(days[0].covered_ms, H + 20 * SEC);
    assert_eq!(days[0].post_seconds, 3600);
    assert_eq!((days[1].approved_ms, days[1].draft_count), (0, 2));

    draft.assign(&source, &[2, 3], "DEMO-12").unwrap();
    let days = source.day_totals(&draft.rows);
    assert_eq!(days[0].covered_ms, days[0].approved_ms);
    assert_eq!(days[0].post_seconds, 91 * 60, "30 s over rounds up once");
    // An unticked row is simply not passed.
    assert_eq!(source.day_totals([])[0].covered_ms, 0);
}

// ----- from the database -------------------------------------------------------------------

/// A store with an approved hour of added time at each local `(date, hour)`, decided in `tz`.
fn store_with<Tz: TimeZone>(tz: &Tz, name: &str, times: &[(&str, u32)]) -> SqliteStore {
    let mut store = SqliteStore::open_in_memory().unwrap();
    let now = utc("2026-12-01T00:00:00Z");
    for (day, hour) in times {
        let day = local_day_bounds(date(day), tz).unwrap();
        let offset = tz.offset_from_utc_datetime(&day.start.naive_utc());
        let minutes = chrono::Offset::fix(&offset).local_minus_utc() / 60;
        let start = tz
            .from_local_datetime(&day.date.and_hms_opt(*hour, 0, 0).unwrap())
            .single()
            .unwrap()
            .with_timezone(&Utc);
        let id = store
            .add_unobserved_time(
                &ReviewDay {
                    day,
                    time_zone: name.into(),
                    utc_offset_minutes: minutes,
                    gap_threshold: TimeDelta::minutes(5),
                    live: None,
                    now,
                },
                UnobservedRange {
                    start,
                    end: start + TimeDelta::hours(1),
                },
                &EntryFields {
                    project: None,
                    category: Some(ActivityCategory::OtherWork),
                    note: None,
                },
            )
            .unwrap();
        store.approve_allocations(&[id], now).unwrap();
    }
    store
}

/// The `started` of every row when exported in `tz`.
fn started<Tz: TimeZone>(
    store: &SqliteStore,
    tz: &Tz,
    name: Option<&str>,
    day: &str,
) -> Vec<String> {
    let first: NaiveDate = date(day);
    let days = DateRange::new(first, first).unwrap().resolve(tz).unwrap();
    let options = ExportOptions {
        time_zone_name: name.map(str::to_owned),
        gap_threshold: TimeDelta::minutes(5),
        generated_at: utc("2026-12-01T00:00:00Z"),
        generator_version: "test".into(),
    };
    let (document, offsets) = document_with_offsets_from_store(store, &days, tz, &options).unwrap();
    assert_eq!(document.schema_version, v1::SCHEMA_VERSION_1_2);
    let source = DraftSource::new(&document, &offsets, tickets()).unwrap();
    // One ticket each, so every entry shows its own start.
    let lines = source
        .entry_ids()
        .zip(["DEMO-12", "DEMO-13", "DEMO-14"])
        .map(|(id, key)| line(&[id], key, "Work"))
        .collect();
    let draft = Draft::from_plan(&source, &plan(lines, &[]));
    assert!(
        draft
            .rows
            .iter()
            .all(|r| r.seconds == 3600 && r.added_ms == H)
    );
    draft.rows.into_iter().map(|r| r.started).collect()
}

#[test]
fn on_a_daylight_saving_day_each_start_has_the_offset_of_its_moment() {
    const ZONE: &str = "Europe/Berlin";
    let tz = chrono_tz::Europe::Berlin;
    let spring = store_with(&tz, ZONE, &[("2026-03-29", 1), ("2026-03-29", 9)]);
    assert_eq!(
        started(&spring, &tz, Some(ZONE), "2026-03-29"),
        [
            "2026-03-29T01:00:00.000+0100",
            "2026-03-29T09:00:00.000+0200"
        ]
    );
    // With the offset of the start of the day, 23:00 would become the next date.
    let autumn = store_with(&tz, ZONE, &[("2026-10-25", 1), ("2026-10-25", 23)]);
    assert_eq!(
        started(&autumn, &tz, Some(ZONE), "2026-10-25"),
        [
            "2026-10-25T01:00:00.000+0200",
            "2026-10-25T23:00:00.000+0100"
        ]
    );
}

#[test]
fn an_entry_decided_in_another_zone_keeps_its_stored_offset() {
    let store = store_with(&hours(7), "Asia/Jakarta", &[("2026-01-05", 9)]);
    let berlin = chrono_tz::Europe::Berlin;
    for name in [Some("Europe/Berlin"), None] {
        assert_eq!(
            started(&store, &berlin, name, "2026-01-05"),
            ["2026-01-05T09:00:00.000+0700"]
        );
    }
    // Same offset at the start of the day, another zone: no daylight saving applied.
    let lagos = store_with(&hours(1), "Africa/Lagos", &[("2026-03-29", 9)]);
    assert_eq!(
        started(&lagos, &berlin, Some("Europe/Berlin"), "2026-03-29"),
        ["2026-03-29T09:00:00.000+0100"]
    );
}
