//! The exact JSON for Claude (proposal §4).
#![expect(clippy::unwrap_used, reason = "tests")]

mod common;

use common::*;
use serde_json::{Value, json};
use worklog_drafting::{DevelopmentTitles, DraftSource, InputError, MAX_INPUT_BYTES, MAX_TICKETS};
use worklog_exporter::v1::{self, Category};

/// Two days: coding with a known key, a meeting, time you added, and a bare entry.
fn fixed_document() -> v1::ExportDocument {
    let mut document = document(
        "2026-01-05",
        vec![
            vec![
                entry(18, "2026-01-05T02:02:00Z", 80 * MIN, 10 * MIN, 0)
                    .note("Cart totals: \"rounding\"\nand tests")
                    .about(3, Category::Development)
                    .keys(&["DEMO-12"]),
                entry(19, "2026-01-05T04:00:00Z", 29 * MIN + 30 * SEC, 0, 0)
                    .about(3, Category::MeetingDiscussion),
            ],
            vec![
                entry(24, "2026-01-06T06:00:00Z", 0, 0, 45 * MIN).note("Call with the bank"),
                entry(25, "2026-01-06T07:00:00Z", 29 * SEC, 0, 0),
            ],
        ],
    );
    document.days[0].activity = Some(vec![
        event("1", "commit", "DEMO-12 Round once", None, &[18]),
        event("2", "commit", "DEMO-12 Round once", None, &[18]),
        event(
            "3",
            "merge_request",
            "Fix cart total",
            Some("feature/DEMO-12-cart"),
            &[18, 19],
        ),
        // Someone else's request that you reviewed, and work no entry covers.
        event(
            "4",
            "review",
            "SENTINEL-COLLEAGUE",
            Some("SENTINEL-BRANCH"),
            &[18],
        ),
        event("5", "review_comment", "SENTINEL-COLLEAGUE", None, &[19]),
        event("6", "approval", "SENTINEL-COLLEAGUE", None, &[19]),
        event("7", "commit", "SENTINEL-NOT-LINKED", None, &[]),
    ]);
    document.days[0]
        .entries
        .as_mut()
        .unwrap()
        .summary
        .draft_count = 2;
    document
}

fn fixed_source() -> DraftSource {
    let document = fixed_document();
    DraftSource::new(&document, &offsets(&document, hours(7)), tickets()).unwrap()
}

/// Compares the exact bytes with a golden file, whose layout is for reading only.
fn assert_golden(input: &str, golden: &str) {
    let mut compact = String::new();
    let (mut in_string, mut escaped) = (false, false);
    for c in golden.chars() {
        if in_string || !c.is_whitespace() {
            compact.push(c);
        }
        if c == '"' && !escaped {
            in_string = !in_string;
        }
        escaped = c == '\\' && !escaped;
    }
    assert_eq!(input, compact);
}

#[test]
fn the_json_is_exactly_the_golden_file() {
    let input = fixed_source()
        .claude_input(DevelopmentTitles::default())
        .unwrap();
    assert_golden(&input.json, include_str!("golden/input.json"));
    assert_eq!(
        (
            input.entry_count,
            input.ticket_count,
            input.development_count
        ),
        (4, 3, 0)
    );
}

#[test]
fn titles_and_branches_are_added_only_with_the_switch() {
    let source = fixed_source();
    let without = source.claude_input(DevelopmentTitles::Exclude).unwrap();
    for absent in [
        "Round once",
        "Fix cart total",
        "feature/",
        "\"development\":",
    ] {
        assert!(!without.json.contains(absent), "{absent}");
    }
    let with = source.claude_input(DevelopmentTitles::Include).unwrap();
    assert_golden(&with.json, include_str!("golden/input_with_titles.json"));
    assert_eq!(with.development_count, 3);
}

#[test]
fn nothing_else_of_the_document_is_ever_sent() {
    let document = fixed_document();
    // The sentinels are really there.
    let whole = serde_json::to_string(&document).unwrap().to_lowercase();
    for planted in [
        "sentinel-title",
        "atatt",
        "@example.com",
        "atlassian.net",
        "987654",
    ] {
        assert!(whole.contains(planted), "{planted}");
    }
    for titles in [DevelopmentTitles::Exclude, DevelopmentTitles::Include] {
        let json = fixed_source().claude_input(titles).unwrap().json;
        let lower = json.to_lowercase();
        for leaked in [
            "sentinel",
            "atatt",
            "@",
            "http",
            "atlassian",
            ".exe",
            "987654",
            "session",
            "drafts",
        ] {
            assert!(!lower.contains(leaked), "{leaked} leaked: {json}");
        }
    }
}

#[test]
fn documents_without_what_drafting_needs_are_refused() {
    let offsets = offsets(&fixed_document(), hours(7));

    let mut records_only = fixed_document();
    records_only.days[1].entries = None;
    assert!(matches!(
        DraftSource::new(&records_only, &offsets, tickets()),
        Err(InputError::WrongContents)
    ));

    let mut without_activity = fixed_document();
    without_activity.days[0].entries.as_mut().unwrap().approved[0].ticket_keys = None;
    assert!(matches!(
        DraftSource::new(&without_activity, &offsets, tickets()),
        Err(InputError::WrongContents)
    ));

    let mut missing = offsets.clone();
    missing.remove(&24);
    assert!(matches!(
        DraftSource::new(&fixed_document(), &missing, tickets()),
        Err(InputError::MissingOffset { entry_id: 24 })
    ));

    let mut empty = fixed_document();
    empty.days[0].entries.as_mut().unwrap().approved[1]
        .ranges
        .clear();
    assert!(matches!(
        DraftSource::new(&empty, &offsets, tickets()),
        Err(InputError::NoTime { entry_id: 19 })
    ));
}

#[test]
fn two_hundred_tickets_fit_and_one_more_is_an_error() {
    let document = fixed_document();
    let build = |count: usize| {
        let mut tickets: Vec<_> = (1..=count)
            .map(|n| ticket(&format!("DEMO-{n}"), "Made up"))
            .collect();
        // Listed twice: counts once.
        tickets.push(tickets[0].clone());
        DraftSource::new(&document, &offsets(&document, hours(7)), tickets)
            .unwrap()
            .claude_input(DevelopmentTitles::Exclude)
    };
    assert_eq!(build(MAX_TICKETS).unwrap().ticket_count, MAX_TICKETS);
    let err = build(MAX_TICKETS + 1).unwrap_err();
    assert!(matches!(err, InputError::TooManyTickets { found: 201 }));
    assert!(err.to_string().contains("201 tickets"), "{err}");
}

#[test]
fn the_size_limit_is_exact_and_never_cuts() {
    let with_note = |length: usize| {
        let mut document = fixed_document();
        document.days[0].entries.as_mut().unwrap().approved[0].note = Some("x".repeat(length));
        DraftSource::new(&document, &offsets(&document, hours(7)), tickets())
            .unwrap()
            .claude_input(DevelopmentTitles::Exclude)
    };
    let base = with_note(1).unwrap().json.len() - 1;
    assert_eq!(
        with_note(MAX_INPUT_BYTES - base).unwrap().json.len(),
        MAX_INPUT_BYTES
    );
    let err = with_note(MAX_INPUT_BYTES - base + 1).unwrap_err();
    assert!(matches!(err, InputError::TooLarge { bytes } if bytes == MAX_INPUT_BYTES + 1));
    assert!(err.to_string().contains("257 KiB"), "{err}");
    assert!(err.to_string().contains("shorter range"), "{err}");
}

#[test]
fn an_empty_day_gives_empty_lists() {
    let document = document("2026-01-05", vec![vec![]]);
    let input = DraftSource::new(&document, &offsets(&document, hours(7)), Vec::new())
        .unwrap()
        .claude_input(DevelopmentTitles::Include)
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&input.json).unwrap(),
        json!({"entries": [], "tickets": []})
    );
}
