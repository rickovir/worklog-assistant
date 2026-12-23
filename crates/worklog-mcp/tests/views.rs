//! Views (proposal §9): golden responses from the published example documents, review
//! states, grouping and totals, warnings, an empty range, a daylight-saving day, and
//! argument validation.
//!
//! The golden files are in `tests/golden/`. Regenerate them deliberately with
//! `UPDATE_GOLDEN=1 cargo test -p worklog-mcp --test views` and review the diff.
#![expect(clippy::unwrap_used, reason = "tests")]

mod common;

use std::path::PathBuf;

use chrono::TimeDelta;
use serde::Serialize;
use worklog_exporter::{DateRange, v1};
use worklog_mcp::views::{EntryTotals, ReviewState};
use worklog_mcp::{
    DatabaseState, Detail, ExposedDocument, Exposure, GroupBy, QueryError, Source, expose, get_day,
    get_entries, list_days, status,
};

use common::{TZ, date, empty_db, options, read, seeded_db, utc};

fn example(version: &str) -> v1::ExportDocument {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!(
        "../../docs/schema/activity-export-v{version}.example.json"
    ));
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn with_activity() -> Exposure {
    Exposure {
        development_activity: true,
        ..Exposure::default()
    }
}

fn assert_golden<T: Serialize>(name: &str, value: &T) {
    let mut actual = serde_json::to_string_pretty(value).unwrap();
    actual.push('\n');
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(format!("{name}.json"));
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        std::fs::write(&path, &actual).unwrap();
    }
    let expected = std::fs::read_to_string(&path)
        .unwrap_or_default()
        .replace("\r\n", "\n");
    assert_eq!(actual, expected, "{name} changed; see the module docs");
}

// ----- golden responses ------------------------------------------------------------------

#[test]
fn golden_responses_from_the_1_1_example() {
    let doc = expose(example("1.1"), Exposure::default());
    let date = doc.document().days[0].date;
    assert_golden("list_days-1.1", &list_days(&doc));
    assert_golden(
        "get_entries-dayProject-1.1",
        &get_entries(&doc, GroupBy::DayProject),
    );
    assert_golden(
        "get_entries-category-1.1",
        &get_entries(&doc, GroupBy::Category),
    );
    assert_golden(
        "get_day-summary-1.1",
        &get_day(&doc, date, Detail::Summary, None).unwrap(),
    );
    assert_golden(
        "get_day-timeline-1.1",
        &get_day(&doc, date, Detail::Timeline, None).unwrap(),
    );
}

#[test]
fn golden_responses_from_the_1_2_example() {
    let doc = expose(example("1.2"), with_activity());
    let date = doc.document().days[0].date;
    assert_golden("list_days-1.2", &list_days(&doc));
    assert_golden(
        "get_entries-dayProject-1.2",
        &get_entries(&doc, GroupBy::DayProject),
    );
    assert_golden(
        "get_day-summary-1.2",
        &get_day(&doc, date, Detail::Summary, None).unwrap(),
    );
}

#[test]
fn golden_status() {
    let now = utc("2026-12-07T05:30:00Z");
    let tz_name = Some("Asia/Jakarta".to_owned());
    let mut ready = status(
        DatabaseState::Ready,
        Exposure::default(),
        now,
        &TZ,
        tz_name.clone(),
    );
    assert_eq!(ready.server_version, worklog_mcp::SERVER_VERSION);
    // A fixed one in the file, so a new version does not change it.
    ready.server_version = "0.1.0".to_owned();
    assert_golden("get_status", &ready);
    let outdated = status(
        DatabaseState::ServerOutdated { found: 99 },
        with_activity(),
        now,
        &TZ,
        tz_name,
    );
    assert_eq!(outdated.export_schema_version, "1.2");
    assert_eq!(outdated.database.schema_version, Some(99));
    assert!(
        outdated
            .database
            .message
            .unwrap()
            .contains("update worklog-mcp")
    );
    // Today is the local date: 23:30 UTC is already tomorrow in Jakarta.
    let late = status(
        DatabaseState::Missing,
        Exposure::default(),
        utc("2026-12-07T23:30:00Z"),
        &TZ,
        None,
    );
    assert_eq!(late.today, date("2026-12-08"));
    assert_eq!(late.time_zone.utc_offset, "+07:00");
    assert_eq!(late.database.schema_version, None);
}

#[test]
fn the_1_2_example_without_the_flag_is_the_1_1_example() {
    let stripped = expose(example("1.2"), Exposure::default());
    let plain = expose(example("1.1"), Exposure::default());
    assert_eq!(stripped.document(), plain.document());
}

// ----- review states ---------------------------------------------------------------------

#[test]
fn each_review_state_from_a_real_database() {
    let db = seeded_db();
    let doc = read(&db, Exposure::default(), "2026-12-07", "2026-12-10");
    let days = list_days(&doc);
    let states: Vec<_> = days.days.iter().map(|d| (d.date, d.review_state)).collect();
    assert_eq!(
        states,
        [
            (date("2026-12-07"), ReviewState::InProgress),
            (date("2026-12-08"), ReviewState::NotReviewed),
            (date("2026-12-09"), ReviewState::NoActivity),
            (date("2026-12-10"), ReviewState::Reviewed),
        ]
    );
    let first = &days.days[0];
    assert_eq!(first.entries.approved_count, 2);
    assert_eq!(first.entries.draft_count, 1);
    assert_eq!(first.entries.unobserved_ms, 30 * 60_000);
    assert_eq!(first.session_count, 1);
    assert_eq!(first.event_count, None);
    assert_eq!(days.range.time_zone.as_deref(), Some("Asia/Jakarta"));
    let with = list_days(&read(&db, with_activity(), "2026-12-07", "2026-12-10"));
    let counts: Vec<_> = with.days.iter().map(|d| d.event_count).collect();
    assert_eq!(counts, [Some(4), Some(0), Some(0), Some(0)]);
}

// ----- get_entries -----------------------------------------------------------------------

fn sum(entries: impl IntoIterator<Item = v1::Entry>) -> EntryTotals {
    let mut totals = EntryTotals::default();
    for entry in entries {
        totals.add(&entry);
    }
    totals
}

#[test]
fn every_grouping_keeps_observed_and_unobserved_apart_and_adds_up() {
    let db = seeded_db();
    let doc = read(&db, Exposure::default(), "2026-12-07", "2026-12-10");
    let range = doc.document().summary.entries.unwrap();
    for group_by in [
        GroupBy::None,
        GroupBy::Day,
        GroupBy::Project,
        GroupBy::Category,
        GroupBy::DayProject,
    ] {
        let view = get_entries(&doc, group_by);
        assert_eq!(view.group_by, group_by);
        assert!(view.truncated.is_none());
        // Range totals are the export's.
        assert_eq!(
            (
                view.totals.approved_count,
                view.totals.observed_active_ms,
                view.totals.observed_idle_ms,
                view.totals.unobserved_ms
            ),
            (
                range.approved_count,
                range.observed_active_ms,
                range.observed_idle_ms,
                range.unobserved_ms
            ),
            "{group_by:?}"
        );
        // Each group's totals are the sum of its entries; the groups add up to the range.
        let mut all = EntryTotals::default();
        for group in &view.groups {
            assert_eq!(
                group.totals,
                sum(group.entries.iter().map(|e| e.entry.clone()))
            );
            all.approved_count += group.totals.approved_count;
            all.observed_active_ms += group.totals.observed_active_ms;
            all.observed_idle_ms += group.totals.observed_idle_ms;
            all.unobserved_ms += group.totals.unobserved_ms;
            // Unobserved time is never inside an observed total.
            for dated in &group.entries {
                let e = &dated.entry;
                let unobserved: i64 = e
                    .ranges
                    .iter()
                    .filter(|r| r.range_type == v1::RangeType::Unobserved)
                    .map(|r| r.duration_ms)
                    .sum();
                assert_eq!(e.unobserved_ms, unobserved);
                assert_eq!(
                    e.observed_active_ms + e.observed_idle_ms + e.unobserved_ms,
                    e.ranges.iter().map(|r| r.duration_ms).sum::<i64>()
                );
            }
        }
        assert_eq!(all, view.totals, "{group_by:?}");
    }
    assert_eq!(range.unobserved_ms, 30 * 60_000);
}

#[test]
fn group_keys_name_only_what_they_group_by() {
    let db = seeded_db();
    let doc = read(&db, Exposure::default(), "2026-12-07", "2026-12-10");
    let keys = |group_by| -> Vec<serde_json::Value> {
        get_entries(&doc, group_by)
            .groups
            .iter()
            .map(|g| serde_json::to_value(&g.key).unwrap())
            .collect()
    };
    assert_eq!(keys(GroupBy::None), [serde_json::json!({})]);
    assert_eq!(
        keys(GroupBy::Day),
        [
            serde_json::json!({"date": "2026-12-07"}),
            serde_json::json!({"date": "2026-12-10"}),
        ]
    );
    let project = keys(GroupBy::Project);
    assert_eq!(project.len(), 2);
    assert_eq!(project[0]["projectName"], "Worklog");
    assert_eq!(
        project[1],
        serde_json::json!({"projectId": null, "projectName": null})
    );
    let category: Vec<_> = keys(GroupBy::Category)
        .iter()
        .map(|k| k["category"].clone())
        .collect();
    assert_eq!(
        category,
        ["development", "meeting_discussion", "review_testing"]
    );
    let day_project = keys(GroupBy::DayProject);
    assert_eq!(day_project.len(), 4);
    assert_eq!(day_project[0]["date"], "2026-12-07");
    assert_eq!(day_project[0]["projectName"], "Worklog");
    assert_eq!(day_project[1]["projectName"], serde_json::Value::Null);
    // Only projects in use; never the unused one.
    let view = get_entries(&doc, GroupBy::DayProject);
    let names: Vec<_> = view.projects.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["Worklog"]);
}

#[test]
fn warnings_name_drafts_changes_and_dates_not_reviewed() {
    let db = seeded_db();
    let doc = read(&db, Exposure::default(), "2026-12-07", "2026-12-10");
    let warnings = get_entries(&doc, GroupBy::DayProject).warnings;
    assert_eq!(warnings.draft_days.len(), 1);
    assert_eq!(warnings.draft_days[0].date, date("2026-12-07"));
    assert_eq!(warnings.draft_days[0].draft_count, 1);
    assert_eq!(warnings.not_reviewed_dates, [date("2026-12-08")]);
    assert!(warnings.changed_entries.is_empty());
    assert_eq!(warnings.uncovered_activity_ids, None);

    // An entry with changes since you decided.
    let mut changed = example("1.1");
    let entry = &mut changed.days[0].entries.as_mut().unwrap().approved[0];
    entry.changes = vec![v1::ChangeCode::SliceMissing, v1::ChangeCode::ProjectChanged];
    let id = entry.id;
    let warnings = get_entries(&expose(changed, Exposure::default()), GroupBy::None).warnings;
    assert_eq!(warnings.changed_entries.len(), 1);
    assert_eq!(warnings.changed_entries[0].entry_id, id);
    let text = serde_json::to_string(&warnings).unwrap();
    assert!(
        text.contains(r#""changes":["sliceMissing","projectChanged"]"#),
        "{text}"
    );

    // With development activity, events no approved entry covers.
    let activity = get_entries(
        &expose(example("1.2"), with_activity()),
        GroupBy::DayProject,
    );
    assert_eq!(
        activity.warnings.uncovered_activity_ids.unwrap(),
        ["e3", "e4", "e5", "e6"]
    );
    assert_eq!(activity.activity.unwrap().len(), 6);
    assert_eq!(activity.repositories.unwrap().len(), 2);
}

#[test]
fn an_empty_range_has_no_entries_and_no_warnings() {
    let db = empty_db();
    let doc = read(&db, Exposure::default(), "2026-12-01", "2026-12-31");
    let days = list_days(&doc);
    assert_eq!(days.days.len(), 31);
    assert!(
        days.days
            .iter()
            .all(|d| d.review_state == ReviewState::NoActivity)
    );
    let entries = get_entries(&doc, GroupBy::DayProject);
    assert!(entries.groups.is_empty());
    assert_eq!(entries.totals, EntryTotals::default());
    assert!(entries.projects.is_empty());
    assert!(entries.warnings.draft_days.is_empty());
    assert!(entries.warnings.not_reviewed_dates.is_empty());
    assert!(entries.truncated.is_none());
    let day = get_day(&doc, date("2026-12-15"), Detail::Timeline, None).unwrap();
    let page = day.timeline.unwrap();
    assert_eq!((page.total_items, page.items.len()), (0, 0));
    assert!(page.truncated.is_none());
}

#[test]
fn a_daylight_saving_day_has_23_hours_and_two_offsets() {
    let db = empty_db();
    let tz = chrono_tz::America::New_York;
    let source = Source::new(db.path.clone(), Exposure::default());
    let range = DateRange::new(date("2026-03-07"), date("2026-03-09")).unwrap();
    let doc = expose(
        source.read(range, &tz, &options()).unwrap(),
        Exposure::default(),
    );
    assert_eq!(list_days(&doc).days.len(), 3);
    let day = get_day(&doc, date("2026-03-08"), Detail::Summary, None).unwrap();
    assert_eq!(day.utc_offset_at_start, "-05:00");
    assert_eq!(day.utc_offset_at_end, "-04:00");
    let start: chrono::DateTime<chrono::Utc> = day.start.parse().unwrap();
    let end: chrono::DateTime<chrono::Utc> = day.end.parse().unwrap();
    assert_eq!(end - start, TimeDelta::hours(23));
}

// ----- validation ------------------------------------------------------------------------

fn invalid(result: Result<impl std::fmt::Debug, QueryError>) -> String {
    match result {
        Err(QueryError::InvalidParams(message)) => message,
        Ok(value) => panic!("expected invalid params, got {value:?}"),
    }
}

/// The 1.1 example with a timeline of `n` idle items, one minute each.
fn with_timeline(n: usize) -> ExposedDocument {
    let mut doc = example("1.1");
    let day = &mut doc.days[0];
    let start = day.start;
    day.timeline = (0..n)
        .map(|i| {
            let at = start + TimeDelta::minutes(i64::try_from(i).unwrap());
            v1::TimelineEntry::Idle {
                session_id: 7,
                reason: v1::IdleReason::Inactivity,
                start: at,
                end: at + TimeDelta::minutes(1),
                duration_ms: 60_000,
            }
        })
        .collect();
    expose(doc, Exposure::default())
}

#[test]
fn cursors_are_checked() {
    let doc = with_timeline(1_000);
    let day = doc.document().days[0].date;
    let first = get_day(&doc, day, Detail::Timeline, None)
        .unwrap()
        .timeline
        .unwrap();
    let returned = first.items.len();
    let cursor = first.truncated.unwrap().next_cursor.unwrap();

    for bad in [
        "",
        "abc",
        "tl1:2026-12-07:x:1",
        "tl1:2026-12-07:0:1",
        "tl2:2026-12-07:400:1",
        "tl1:2026-12-07:400:1:9",
    ] {
        let message = invalid(get_day(&doc, day, Detail::Timeline, Some(bad)));
        assert!(message.contains("invalid cursor"), "{bad}: {message}");
    }
    let outside = invalid(get_day(&doc, date("2026-12-08"), Detail::Timeline, None));
    assert!(outside.contains("not in the dates read"), "{outside}");
    let mut two_days = example("1.1");
    let mut previous = two_days.days[0].clone();
    previous.date = date("2026-12-06");
    two_days.days.insert(0, previous);
    let two_days = expose(two_days, Exposure::default());
    let wrong_day = invalid(get_day(
        &two_days,
        date("2026-12-06"),
        Detail::Timeline,
        Some(&cursor),
    ));
    assert!(wrong_day.contains("belongs to 2026-12-07"), "{wrong_day}");
    let summary = invalid(get_day(&doc, day, Detail::Summary, Some(&cursor)));
    assert!(summary.contains("detail \"timeline\""), "{summary}");

    // The cursor continues where the page ended, also after items were appended.
    let next = get_day(&with_timeline(1_200), day, Detail::Timeline, Some(&cursor)).unwrap();
    let page = next.timeline.unwrap();
    assert_eq!(page.start_index as usize, returned);
    assert!(page.warnings.is_empty());
    // A changed day restarts at the first item, with a warning.
    let stale = get_day(&with_timeline(300), day, Detail::Timeline, Some(&cursor)).unwrap();
    let page = stale.timeline.unwrap();
    assert_eq!(page.start_index, 0);
    assert_eq!(page.warnings.len(), 1);
    assert!(page.warnings[0].contains("restarts at the first item"));
    let mut shifted = with_timeline(1_000).document().clone();
    if let v1::TimelineEntry::Idle { start, .. } = &mut shifted.days[0].timeline[returned - 1] {
        *start += TimeDelta::seconds(1);
    }
    let shifted = expose(shifted, Exposure::default());
    let page = get_day(&shifted, day, Detail::Timeline, Some(&cursor))
        .unwrap()
        .timeline
        .unwrap();
    assert_eq!(page.start_index, 0);
    assert_eq!(page.warnings.len(), 1);
}
