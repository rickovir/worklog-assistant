//! Output size limits (proposal §5, §9): timeline pages and `get_entries` truncation stay
//! within the 48 KiB budget, concatenate to the full data, and say when they are cut.
#![expect(clippy::unwrap_used, reason = "tests")]

use std::path::PathBuf;

use chrono::{NaiveDate, TimeDelta};
use serde::Serialize;
use worklog_exporter::v1;
use worklog_mcp::views::{EntriesView, EntryTotals};
use worklog_mcp::{
    Detail, ExposedDocument, Exposure, GroupBy, RESPONSE_BUDGET_BYTES, TIMELINE_PAGE_ITEMS, expose,
    get_day, get_entries,
};

fn example() -> v1::ExportDocument {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/schema/activity-export-v1.1.example.json");
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn size<T: Serialize>(value: &T) -> usize {
    serde_json::to_vec(value).unwrap().len()
}

fn minutes(i: usize) -> TimeDelta {
    TimeDelta::seconds(i64::try_from(i).unwrap() * 10)
}

/// The example day with `n` timeline items made by `item(start, i)`.
fn day_with(
    n: usize,
    item: impl Fn(chrono::DateTime<chrono::Utc>, usize) -> v1::TimelineEntry,
) -> ExposedDocument {
    let mut doc = example();
    let start = doc.days[0].start;
    doc.days[0].timeline = (0..n).map(|i| item(start + minutes(i), i)).collect();
    expose(doc, Exposure::default())
}

fn activity(at: chrono::DateTime<chrono::Utc>, i: usize) -> v1::TimelineEntry {
    v1::TimelineEntry::Activity {
        session_id: 7,
        start: at,
        end: at + TimeDelta::seconds(10),
        duration_ms: 10_000,
        app: v1::App {
            kind: v1::AppKind::Application,
            process_name: Some("Code.exe".into()),
            title_state: v1::TitleState::Full,
            window_title: Some(format!(
                "file_{i}.rs - worklog-assistant - Visual Studio Code — a long window title"
            )),
        },
    }
}

fn idle(at: chrono::DateTime<chrono::Utc>, _: usize) -> v1::TimelineEntry {
    v1::TimelineEntry::Unrecorded {
        session_id: 7,
        start: at,
        end: at + TimeDelta::seconds(10),
        duration_ms: 10_000,
    }
}

/// Every page of the day's timeline, following cursors.
fn pages(doc: &ExposedDocument) -> Vec<(usize, worklog_mcp::views::TimelinePage)> {
    let date = doc.document().days[0].date;
    let mut out = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let view = get_day(doc, date, Detail::Timeline, cursor.as_deref()).unwrap();
        let bytes = size(&view);
        let page = view.timeline.unwrap();
        cursor = page.truncated.as_ref().and_then(|t| t.next_cursor.clone());
        out.push((bytes, page));
        if cursor.is_none() {
            return out;
        }
    }
}

#[test]
fn a_day_of_5000_activities_pages_within_the_budget_and_loses_nothing() {
    let doc = day_with(5_000, activity);
    let pages = pages(&doc);
    assert!(
        pages.len() > 5_000 / TIMELINE_PAGE_ITEMS,
        "the byte budget cuts pages"
    );
    let mut all = Vec::new();
    for (i, (bytes, page)) in pages.iter().enumerate() {
        assert!(*bytes <= RESPONSE_BUDGET_BYTES, "page {i}: {bytes} bytes");
        assert!(!page.items.is_empty());
        assert!(page.items.len() <= TIMELINE_PAGE_ITEMS);
        assert_eq!(page.total_items, 5_000);
        assert_eq!(page.start_index as usize, all.len());
        // `truncated` exactly when more follow.
        let last = i + 1 == pages.len();
        assert_eq!(page.truncated.is_none(), last, "page {i}");
        assert!(page.warnings.is_empty());
        all.extend(page.items.iter().cloned());
    }
    assert_eq!(all, doc.document().days[0].timeline);
    // Pages are filled: the budget is used, not wasted.
    let (first_bytes, _) = &pages[0];
    assert!(
        *first_bytes > RESPONSE_BUDGET_BYTES * 9 / 10,
        "{first_bytes}"
    );
}

/// Even the smallest items (about 120 bytes each) reach the byte budget a little before
/// 400 items, so both limits hold and pages stay nearly full.
#[test]
fn the_smallest_items_stay_within_both_limits() {
    let doc = day_with(1_000, idle);
    let pages = pages(&doc);
    let lens: Vec<_> = pages.iter().map(|(_, p)| p.items.len()).collect();
    assert_eq!(lens.iter().sum::<usize>(), 1_000);
    assert_eq!(lens.len(), 3);
    for (bytes, page) in &pages {
        assert!(*bytes <= RESPONSE_BUDGET_BYTES, "{bytes}");
        assert!(page.items.len() <= TIMELINE_PAGE_ITEMS);
    }
    assert!(lens[0] > 380, "{lens:?}");
}

#[test]
fn a_small_day_is_one_page_without_a_marker() {
    let doc = expose(example(), Exposure::default());
    let pages = pages(&doc);
    assert_eq!(pages.len(), 1);
    let (_, page) = &pages[0];
    assert_eq!(page.items, doc.document().days[0].timeline);
    assert!(page.truncated.is_none());
}

// ----- get_entries -----------------------------------------------------------------------

/// 31 copies of the example day, each entry with a long note, so the entries of the
/// range do not fit one response.
fn month_of_long_notes() -> v1::ExportDocument {
    let mut doc = example();
    let template = doc.days[0].clone();
    let first: NaiveDate = "2026-12-01".parse().unwrap();
    doc.days = (0..31)
        .map(|i| {
            let mut day = template.clone();
            day.date = first + TimeDelta::days(i);
            for (n, entry) in day
                .entries
                .as_mut()
                .unwrap()
                .approved
                .iter_mut()
                .enumerate()
            {
                entry.id = i * 10 + i64::try_from(n).unwrap();
                entry.note = Some(format!("{i}: {}", "long worklog note ".repeat(100)));
            }
            day
        })
        .collect();
    doc.range.start_date = first;
    doc.range.end_date = first + TimeDelta::days(30);
    doc
}

fn entry_ids(view: &EntriesView) -> Vec<i64> {
    let mut ids: Vec<_> = view
        .groups
        .iter()
        .flat_map(|g| g.entries.iter().map(|e| e.entry.id))
        .collect();
    ids.sort_unstable();
    ids
}

#[test]
fn get_entries_cuts_by_day_and_keeps_whole_range_totals() {
    let full = month_of_long_notes();
    let all_ids: Vec<i64> = {
        let mut ids: Vec<_> = full
            .days
            .iter()
            .flat_map(|d| d.entries.as_ref().unwrap().approved.iter().map(|e| e.id))
            .collect();
        ids.sort_unstable();
        ids
    };
    let first = get_entries(
        &expose(full.clone(), Exposure::default()),
        GroupBy::DayProject,
    );
    assert!(size(&first) <= RESPONSE_BUDGET_BYTES, "{}", size(&first));
    let truncated = first.truncated.clone().unwrap();
    let next = truncated.next_start_date.unwrap();
    assert!(truncated.message.contains(&next.to_string()));
    // Totals and groups cover the whole range; entries only the leading dates.
    let range = full.summary.entries.unwrap();
    assert_eq!(first.totals.approved_count, 62);
    assert_eq!(first.groups.len(), 62, "one group per date and project");
    let summed = first
        .groups
        .iter()
        .fold(EntryTotals::default(), |mut t, g| {
            t.approved_count += g.totals.approved_count;
            t.unobserved_ms += g.totals.unobserved_ms;
            t
        });
    assert_eq!(summed.approved_count, 62);
    assert_eq!(summed.unobserved_ms, 31 * range.unobserved_ms);
    let returned = first
        .groups
        .iter()
        .filter(|g| !g.entries.is_empty())
        .map(|g| g.key.date.unwrap())
        .max()
        .unwrap();
    assert_eq!(returned + TimeDelta::days(1), next);

    // Asking again from nextStartDate (as the source would read it) returns the rest.
    let mut ids = entry_ids(&first);
    let mut start = Some(next);
    while let Some(from) = start {
        let mut rest = full.clone();
        rest.days.retain(|d| d.date >= from);
        rest.range.start_date = from;
        let view = get_entries(&expose(rest, Exposure::default()), GroupBy::DayProject);
        assert!(size(&view) <= RESPONSE_BUDGET_BYTES);
        ids.extend(entry_ids(&view));
        start = view.truncated.and_then(|t| t.next_start_date);
    }
    ids.sort_unstable();
    assert_eq!(ids, all_ids);
}

#[test]
fn get_entries_fits_without_a_marker_when_small() {
    let view = get_entries(&expose(example(), Exposure::default()), GroupBy::DayProject);
    assert!(view.truncated.is_none());
    assert_eq!(entry_ids(&view).len(), 2);
}
