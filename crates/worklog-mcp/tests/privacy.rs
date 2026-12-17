//! Privacy (proposal §6, §9 and §13): every response, serialized, searched for seeded
//! sentinels from a temporary database read through the server's `Source`.
#![expect(clippy::unwrap_used, reason = "tests")]

mod common;

use serde_json::Value;
use worklog_mcp::{
    DatabaseState, Detail, ExposedDocument, Exposure, GroupBy, get_day, get_entries, list_days,
    status,
};

use common::{
    ACTIVITY_VISIBLE, NOTE_SENTINELS, TITLE_SENTINELS, TZ, assert_never_leaks, contains_all,
    contains_any, json, read, redact_titles, seeded_db, utc,
};

const START: &str = "2026-12-07";
const END: &str = "2026-12-10";

/// Every response a client could get for the document: `list_days`, `get_entries` for
/// every `groupBy`, `get_day` summary and every timeline page of every date, and
/// `get_status`.
fn every_response(doc: &ExposedDocument) -> Vec<String> {
    let mut out = vec![json(&list_days(doc))];
    for group_by in [
        GroupBy::None,
        GroupBy::Day,
        GroupBy::Project,
        GroupBy::Category,
        GroupBy::DayProject,
    ] {
        out.push(json(&get_entries(doc, group_by)));
    }
    for day in &doc.document().days {
        out.push(json(
            &get_day(doc, day.date, Detail::Summary, None).unwrap(),
        ));
        let mut cursor: Option<String> = None;
        loop {
            let page = get_day(doc, day.date, Detail::Timeline, cursor.as_deref()).unwrap();
            cursor = page
                .timeline
                .as_ref()
                .and_then(|t| t.truncated.as_ref())
                .and_then(|t| t.next_cursor.clone());
            out.push(json(&page));
            if cursor.is_none() {
                break;
            }
        }
    }
    out.push(json(&status(
        DatabaseState::Ready,
        doc.exposure(),
        utc("2026-12-11T00:00:00Z"),
        &TZ,
        Some("Asia/Jakarta".into()),
    )));
    out
}

fn keys(text: &str) -> Vec<String> {
    fn walk(value: &Value, out: &mut Vec<String>) {
        match value {
            Value::Object(map) => {
                for (key, value) in map {
                    out.push(key.clone());
                    walk(value, out);
                }
            }
            Value::Array(items) => items.iter().for_each(|v| walk(v, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(&serde_json::from_str(text).unwrap(), &mut out);
    out
}

const ACTIVITY_KEYS: &[&str] = &[
    "activity",
    "repositories",
    "activityIds",
    "ticketKeys",
    "eventCount",
    "developmentActivity",
    "uncoveredActivityIds",
];

fn exposure(window_titles: bool, notes: bool, development_activity: bool) -> Exposure {
    Exposure {
        window_titles,
        notes,
        development_activity,
    }
}

#[test]
fn by_default_titles_and_notes_follow_the_app_and_no_event_at_all() {
    let db = seeded_db();
    let doc = read(&db, Exposure::default(), START, END);
    assert_eq!(doc.document().schema_version, "1.1");
    let responses = every_response(&doc);
    let all = responses.concat();
    assert_never_leaks(&all);
    assert!(
        contains_all(&all, TITLE_SENTINELS),
        "titles follow the app's full mode"
    );
    assert!(contains_all(&all, NOTE_SENTINELS));
    assert!(
        !contains_any(&all, ACTIVITY_VISIBLE),
        "no development activity without the flag"
    );
    // get_status (last) reports `developmentActivity: false`; no data response has
    // any key of schema 1.2.
    let (status, data) = responses.split_last().unwrap();
    for response in data {
        for key in keys(response) {
            assert!(
                !ACTIVITY_KEYS.contains(&key.as_str()),
                "{key} present without the flag"
            );
        }
    }
    // get_status says so.
    assert!(
        status.contains(r#""windowTitles":"appSetting""#),
        "{status}"
    );
    assert!(status.contains(r#""notes":true"#));
    assert!(status.contains(r#""developmentActivity":false"#));
    assert!(status.contains(r#""exportSchemaVersion":"1.1""#));
}

#[test]
fn exclude_window_titles_hides_every_title_and_says_redacted() {
    let db = seeded_db();
    let doc = read(&db, exposure(false, true, true), START, END);
    let responses = every_response(&doc);
    let all = responses.concat();
    assert_never_leaks(&all);
    assert!(!contains_any(&all, TITLE_SENTINELS));
    assert!(!all.contains(r#""titleState":"full""#));
    assert!(all.contains(r#""titleState":"redacted""#));
    assert!(!all.contains(r#""titleMode":"full""#));
    assert_eq!(
        doc.document().privacy.title_mode,
        worklog_exporter::v1::TitleMode::Redacted
    );
    // Everything else is still there: process names, notes and your activity.
    assert!(all.contains("Code.exe"));
    assert!(contains_all(&all, NOTE_SENTINELS));
    assert!(contains_all(&all, ACTIVITY_VISIBLE));
    assert!(
        responses
            .last()
            .unwrap()
            .contains(r#""windowTitles":"excluded""#)
    );
}

#[test]
fn titles_redacted_in_the_app_are_never_shown_whatever_the_flags() {
    let db = seeded_db();
    redact_titles(&db);
    for flags in [Exposure::default(), exposure(true, true, true)] {
        let all = every_response(&read(&db, flags, START, END)).concat();
        assert_never_leaks(&all);
        assert!(!contains_any(&all, TITLE_SENTINELS), "{flags:?}");
        assert!(!all.contains(r#""titleState":"full""#));
    }
}

#[test]
fn exclude_notes_removes_every_note() {
    let db = seeded_db();
    let doc = read(&db, exposure(true, false, false), START, END);
    let all = every_response(&doc).concat();
    assert_never_leaks(&all);
    assert!(!contains_any(&all, NOTE_SENTINELS));
    assert!(contains_all(&all, TITLE_SENTINELS));
    let notes: Vec<_> = doc
        .document()
        .days
        .iter()
        .flat_map(|d| d.entries.iter().flat_map(|e| e.approved.iter()))
        .map(|e| e.note.clone())
        .collect();
    assert_eq!(notes.len(), 4);
    assert!(notes.iter().all(Option::is_none));
}

#[test]
fn development_activity_shows_only_what_adr_0020_allows() {
    let db = seeded_db();
    let doc = read(&db, exposure(true, true, true), START, END);
    assert_eq!(doc.document().schema_version, "1.2");
    let responses = every_response(&doc);
    let all = responses.concat();
    // Never the host, URLs, bodies, file paths, full SHAs or other people.
    assert_never_leaks(&all);
    // Your titles, ticket keys, repository path and short SHA are the point of it.
    assert!(contains_all(&all, ACTIVITY_VISIBLE));
    let days = &responses[0];
    assert!(days.contains(r#""eventCount":4"#), "{days}");
    let entries = &responses[5];
    assert!(
        entries.contains(r#""uncoveredActivityIds":["e1","e2","e3","e4"]"#),
        "{entries}"
    );
    assert!(entries.contains(r#""provider":"gitlab""#));
    assert!(
        responses
            .last()
            .unwrap()
            .contains(r#""developmentActivity":true"#)
    );
}

#[test]
fn every_flag_together_still_leaks_nothing() {
    let db = seeded_db();
    for titles in [true, false] {
        for notes in [true, false] {
            for activity in [true, false] {
                let flags = exposure(titles, notes, activity);
                let all = every_response(&read(&db, flags, START, END)).concat();
                assert_never_leaks(&all);
                assert_eq!(contains_any(&all, TITLE_SENTINELS), titles, "{flags:?}");
                assert_eq!(contains_any(&all, NOTE_SENTINELS), notes, "{flags:?}");
                assert_eq!(contains_any(&all, ACTIVITY_VISIBLE), activity, "{flags:?}");
            }
        }
    }
}
