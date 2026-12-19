//! Claude's plan is untrusted input: every check of proposal §5, choosing by hand, and
//! random plans.
#![expect(clippy::unwrap_used, reason = "tests")]

mod common;

use common::*;
use serde_json::{Value, json};
use worklog_drafting::{
    AssignError, Confidence, Draft, DraftRow, DraftSource, DraftWarning, MAX_COMMENT_CHARS, Plan,
    PlanLine, UnmatchedReason, parse_plan, plan_schema,
};

const H: i64 = 60 * MIN;

/// 2026-01-05: 18 and 19 without keys, 20 names DEMO-12. 2026-01-06: 24 without keys.
fn four_entries() -> DraftSource {
    source(vec![
        vec![
            entry(18, "2026-01-05T02:00:00Z", H, 0, 0).note("Cart"),
            entry(19, "2026-01-05T03:00:00Z", H, 0, 0).note("Planning"),
            entry(20, "2026-01-05T04:00:00Z", H, 0, 0)
                .note("Rounding")
                .keys(&["DEMO-12"]),
        ],
        vec![entry(24, "2026-01-06T02:00:00Z", H, 0, 0).note("Bank")],
    ])
}

fn rows(draft: &Draft) -> Vec<(String, &str, &[i64])> {
    draft
        .rows
        .iter()
        .map(|r: &DraftRow| {
            (
                r.date.to_string(),
                r.ticket_key.as_str(),
                r.entry_ids.as_slice(),
            )
        })
        .collect()
}

fn reasons(draft: &Draft) -> Vec<(i64, &UnmatchedReason)> {
    draft
        .unmatched
        .iter()
        .map(|u| (u.entry_id, &u.reason))
        .collect()
}

fn check(source: &DraftSource, plan: &Plan) -> Draft {
    let draft = Draft::from_plan(source, plan);
    assert_each_once(source, &draft);
    draft
}

#[test]
fn a_good_plan_passes_unchanged() {
    let source = four_entries();
    let draft = check(
        &source,
        &plan(
            vec![
                line(&[18, 20], "DEMO-12", "Fixed cart total rounding"),
                line(&[19], "DEMO-13", "Planned the week"),
            ],
            &[(24, "No ticket fits")],
        ),
    );
    assert_eq!(
        rows(&draft),
        [
            ("2026-01-05".into(), "DEMO-12", &[18, 20][..]),
            ("2026-01-05".into(), "DEMO-13", &[19][..]),
        ]
    );
    assert_eq!(draft.rows[0].comment, "Fixed cart total rounding");
    assert_eq!(draft.rows[0].confidence, Some(Confidence::High));
    assert_eq!(draft.rows[0].reason.as_deref(), Some("Fits"));
    assert!(!draft.rows[0].known_key, "18 names no ticket");
    assert_eq!(
        reasons(&draft),
        [(
            24,
            &UnmatchedReason::NoMatch {
                reason: "No ticket fits".into()
            }
        )]
    );
    assert_eq!(draft.warnings, []);
}

#[test]
fn ids_that_were_not_sent_are_dropped() {
    let source = four_entries();
    let draft = check(
        &source,
        &plan(
            vec![
                line(&[18, 999, -1, 999], "DEMO-12", "Cart"),
                line(&[77], "DEMO-13", "Invented"),
            ],
            &[(19, ""), (24, ""), (78, "Invented")],
        ),
    );
    assert_eq!(
        rows(&draft),
        [("2026-01-05".into(), "DEMO-12", &[18, 20][..])]
    );
    assert_eq!(draft.warnings, [DraftWarning::UnknownEntries { count: 4 }]);
}

#[test]
fn a_repeated_entry_stays_in_the_first_line_only() {
    let source = four_entries();
    let draft = check(
        &source,
        &plan(
            vec![
                line(&[18, 18], "DEMO-13", "First"),
                line(&[18, 19], "DEMO-14", "Second"),
            ],
            &[(19, "also here"), (24, "")],
        ),
    );
    assert_eq!(
        rows(&draft),
        [
            ("2026-01-05".into(), "DEMO-13", &[18][..]),
            ("2026-01-05".into(), "DEMO-14", &[19][..]),
            ("2026-01-05".into(), "DEMO-12", &[20][..]),
        ]
    );
    assert_eq!(
        draft.warnings,
        [DraftWarning::RepeatedEntries {
            entry_ids: vec![18, 19]
        }]
    );
}

#[test]
fn a_missing_entry_goes_to_unmatched_unless_its_work_names_the_ticket() {
    let source = four_entries();
    let draft = check(&source, &plan(vec![line(&[18], "DEMO-13", "Cart")], &[]));
    assert_eq!(
        reasons(&draft),
        [
            (19, &UnmatchedReason::Missing),
            (24, &UnmatchedReason::Missing)
        ]
    );
    let known = &draft.rows[1];
    assert_eq!(
        (known.ticket_key.as_str(), known.known_key),
        ("DEMO-12", true)
    );
    assert_eq!(known.comment, "Rounding", "its note");
    assert_eq!((known.confidence, &known.reason), (None, &None));
}

#[test]
fn a_ticket_that_is_not_listed_sends_its_entries_to_unmatched() {
    let source = four_entries();
    let long = format!("DEMO-999\u{202e}\n{}", "9".repeat(100));
    let draft = check(
        &source,
        &plan(
            vec![
                line(&[18], "DEMO-999", "8 hours"),
                line(&[19], "demo-12", "Wrong case"),
                line(&[24], &long, ""),
            ],
            &[],
        ),
    );
    let listed = |key: &str| UnmatchedReason::TicketNotListed {
        ticket_key: key.into(),
    };
    let cut = format!("DEMO-999 {}", "9".repeat(31));
    assert_eq!(
        reasons(&draft),
        [
            (18, &listed("DEMO-999")),
            (19, &listed("demo-12")),
            (24, &listed(&cut))
        ]
    );
    assert_eq!(rows(&draft).len(), 1, "only the known key is left");
}

#[test]
fn the_known_key_wins_over_claude() {
    let source = four_entries();
    let mut other = line(&[19, 20], "DEMO-13", "Planning");
    other.confidence = Confidence::Low;
    let draft = check(&source, &plan(vec![other], &[(18, ""), (24, "")]));
    assert_eq!(
        rows(&draft),
        [
            ("2026-01-05".into(), "DEMO-13", &[19][..]),
            ("2026-01-05".into(), "DEMO-12", &[20][..]),
        ]
    );
    assert_eq!(
        draft.rows[1].comment, "Rounding",
        "not the other ticket's comment"
    );
    assert_eq!(
        draft.warnings,
        [DraftWarning::KnownKeyWins {
            entry_id: 20,
            ticket_key: "DEMO-12".into(),
            suggested: "DEMO-13".into()
        }]
    );
    // Also over "no ticket fits".
    let draft = check(&source, &plan(vec![], &[(20, "No idea")]));
    assert_eq!(rows(&draft), [("2026-01-05".into(), "DEMO-12", &[20][..])]);
}

#[test]
fn a_known_key_outside_the_list_is_never_replaced_by_claude() {
    let source = source(vec![vec![
        entry(1, "2026-01-05T02:00:00Z", H, 0, 0).keys(&["OTHER-5"]),
        entry(2, "2026-01-05T03:00:00Z", H, 0, 0).keys(&["DEMO-12", "DEMO-13"]),
    ]]);
    let not_listed = UnmatchedReason::KnownKeyNotListed {
        ticket_key: "OTHER-5".into(),
    };
    for key in ["DEMO-12", "OTHER-5"] {
        let draft = check(&source, &plan(vec![line(&[1, 2], key, "Work")], &[]));
        assert_eq!(reasons(&draft)[0], (1, &not_listed));
    }
    // Two keys decide nothing: Claude may choose, and so may you.
    let draft = check(&source, &plan(vec![line(&[2], "DEMO-14", "Work")], &[]));
    assert_eq!(rows(&draft), [("2026-01-05".into(), "DEMO-14", &[2][..])]);
}

#[test]
fn a_line_over_two_dates_is_split() {
    let source = four_entries();
    let draft = check(
        &source,
        &plan(vec![line(&[24, 18], "DEMO-14", "Image")], &[(19, "")]),
    );
    assert_eq!(
        rows(&draft),
        [
            ("2026-01-05".into(), "DEMO-14", &[18][..]),
            ("2026-01-05".into(), "DEMO-12", &[20][..]),
            ("2026-01-06".into(), "DEMO-14", &[24][..]),
        ]
    );
    assert_eq!(draft.rows[0].comment, "Image");
    assert_eq!(draft.rows[2].comment, "Image");
    assert_eq!(draft.rows[2].seconds, 3600);
}

#[test]
fn lines_of_one_date_and_ticket_are_joined() {
    let source = four_entries();
    let mut second = line(&[19], "DEMO-12", "Tests");
    second.confidence = Confidence::Low;
    second.reason = "Maybe".into();
    let third = line(&[20], "DEMO-12", "Cart");
    let draft = check(
        &source,
        &plan(
            vec![line(&[18], "DEMO-12", "Cart"), second, third],
            &[(24, "")],
        ),
    );
    assert_eq!(
        rows(&draft),
        [("2026-01-05".into(), "DEMO-12", &[18, 19, 20][..])]
    );
    let row = &draft.rows[0];
    assert_eq!(row.comment, "Cart\nTests");
    assert_eq!(row.confidence, Some(Confidence::Low), "the lowest");
    assert_eq!(row.reason.as_deref(), Some("Fits Maybe"));
    assert_eq!(row.seconds, 3 * 3600);
}

#[test]
fn comments_are_plain_text_of_at_most_a_thousand_characters() {
    let source = four_entries();
    let long = "é".repeat(MAX_COMMENT_CHARS + 1);
    let draft = check(
        &source,
        &plan(
            vec![
                line(
                    &[18],
                    "DEMO-13",
                    "Fixed\u{0} it\u{1b}\r\nand\ttested\u{202e}",
                ),
                line(&[19], "DEMO-14", &long),
                line(&[24], "DEMO-14", " \u{7} "),
            ],
            &[],
        ),
    );
    assert_eq!(draft.rows[0].comment, "Fixed it\nand tested");
    assert_eq!(draft.rows[1].comment, "é".repeat(MAX_COMMENT_CHARS));
    assert_eq!(
        draft.rows[3].comment, "Bank",
        "an empty comment becomes the note"
    );
    assert_eq!(
        draft.warnings,
        [DraftWarning::CommentCut {
            date: date("2026-01-05"),
            ticket_key: "DEMO-14".into()
        }]
    );
}

#[test]
fn without_claude_known_keys_are_filled_in_and_the_rest_wait() {
    let source = source(vec![vec![
        entry(1, "2026-01-05T02:00:00Z", H, 0, 0)
            .note("A")
            .keys(&["DEMO-12"]),
        entry(2, "2026-01-05T03:00:00Z", H, 0, 0)
            .note("B")
            .keys(&["DEMO-12"]),
        entry(3, "2026-01-05T04:00:00Z", H, 0, 0).keys(&["DEMO-12", "DEMO-13"]),
        entry(4, "2026-01-05T05:00:00Z", H, 0, 0),
        entry(5, "2026-01-05T06:00:00Z", H, 0, 0).keys(&["OTHER-5"]),
    ]]);
    let draft = Draft::without_claude(&source);
    assert_each_once(&source, &draft);
    assert_eq!(
        rows(&draft),
        [("2026-01-05".into(), "DEMO-12", &[1, 2][..])]
    );
    assert_eq!(draft.rows[0].comment, "A\nB");
    assert!(draft.rows[0].known_key);
    assert_eq!(
        reasons(&draft),
        [
            (
                3,
                &UnmatchedReason::SeveralKnownKeys {
                    ticket_keys: vec!["DEMO-12".into(), "DEMO-13".into()]
                }
            ),
            (4, &UnmatchedReason::NoKnownKey),
            (
                5,
                &UnmatchedReason::KnownKeyNotListed {
                    ticket_key: "OTHER-5".into()
                }
            ),
        ]
    );
}

#[test]
fn entries_can_be_put_on_a_ticket_by_hand() {
    let source = four_entries();
    let mut draft = Draft::without_claude(&source);
    draft.assign(&source, &[19, 18, 24], "DEMO-13").unwrap();
    assert_each_once(&source, &draft);
    assert_eq!(
        rows(&draft),
        [
            ("2026-01-05".into(), "DEMO-13", &[18, 19][..]),
            ("2026-01-05".into(), "DEMO-12", &[20][..]),
            ("2026-01-06".into(), "DEMO-13", &[24][..]),
        ]
    );
    assert_eq!(draft.rows[0].comment, "Cart\nPlanning");
    assert_eq!(draft.unmatched, []);

    // Into an existing row, overriding a known key.
    draft.assign(&source, &[20], "DEMO-13").unwrap();
    assert_each_once(&source, &draft);
    assert_eq!(draft.rows[0].entry_ids, [18, 19, 20]);
    assert_eq!(draft.rows[0].seconds, 3 * 3600);
    assert!(!draft.rows[0].known_key);
}

#[test]
fn a_moved_row_keeps_its_comment_but_not_claudes_confidence() {
    let source = four_entries();
    let mut draft = Draft::from_plan(
        &source,
        &plan(
            vec![line(&[18, 19], "DEMO-13", "Claude's words")],
            &[(24, "")],
        ),
    );
    // Part of it: the rest keeps the comment, the moved entry brings its note.
    let mut part = draft.clone();
    part.assign(&source, &[19], "DEMO-14").unwrap();
    assert_each_once(&source, &part);
    assert_eq!(part.rows[0].comment, "Claude's words");
    assert_eq!(part.rows[0].confidence, Some(Confidence::High));
    assert_eq!(part.rows[1].comment, "Planning");
    assert_eq!(part.rows[1].confidence, None);

    draft.assign(&source, &[18, 19], "DEMO-14").unwrap();
    assert_each_once(&source, &draft);
    let moved = &draft.rows[0];
    assert_eq!(moved.ticket_key, "DEMO-14");
    assert_eq!(moved.comment, "Claude's words");
    assert_eq!((moved.confidence, &moved.reason), (None, &None));

    // To where it already is: nothing changes.
    let before = draft.clone();
    draft.assign(&source, &[18], "DEMO-14").unwrap();
    assert_eq!(draft, before);
}

#[test]
fn a_refused_choice_changes_nothing() {
    let source = four_entries();
    let mut draft = Draft::without_claude(&source);
    let before = draft.clone();
    assert_eq!(
        draft.assign(&source, &[18], "DEMO-99"),
        Err(AssignError::UnknownTicket("DEMO-99".into()))
    );
    assert_eq!(
        draft.assign(&source, &[18, 99], "DEMO-12"),
        Err(AssignError::UnknownEntry(99))
    );
    assert_eq!(draft, before);
}

#[test]
fn only_the_shape_of_the_schema_is_a_plan() {
    let good = json!({
        "lines": [{
            "entryIds": [18, 19], "ticketKey": "DEMO-12", "comment": "Fixed",
            "confidence": "high", "reason": "Same key", "minutes": 480
        }],
        "unmatched": [{ "entryId": 24, "reason": "No ticket fits" }]
    });
    let plan = parse_plan(good.clone()).unwrap();
    assert_eq!(plan.lines[0].entry_ids, [18, 19]);
    assert_eq!(plan.unmatched[0].entry_id, 24);

    let with = |pointer: &str, value: Value| {
        let mut bad = good.clone();
        *bad.pointer_mut(pointer).unwrap() = value;
        bad
    };
    for bad in [
        Value::Null,
        json!("a plan"),
        json!({"lines": []}),
        with("/lines/0/entryIds", json!(["18"])),
        with("/lines/0/entryIds", json!([18.5])),
        with("/lines/0/confidence", json!("certain")),
        with("/lines/0/comment", Value::Null),
    ] {
        let err = parse_plan(bad.clone()).unwrap_err();
        assert_eq!(
            err.to_string(),
            "Claude did not return a usable draft",
            "{bad}"
        );
    }
}

#[test]
fn the_schema_names_exactly_the_fields_that_are_read() {
    let schema = plan_schema();
    let required = |pointer: &str| {
        let object = schema.pointer(pointer).unwrap();
        assert_eq!(object["additionalProperties"], false, "{pointer}");
        let mut properties: Vec<&str> = object["properties"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        let mut required: Vec<&str> = object["required"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        properties.sort_unstable();
        required.sort_unstable();
        assert_eq!(properties, required, "{pointer}");
        required
    };
    assert_eq!(required(""), ["lines", "unmatched"]);
    assert_eq!(
        required("/properties/lines/items"),
        ["comment", "confidence", "entryIds", "reason", "ticketKey"]
    );
    assert_eq!(
        required("/properties/unmatched/items"),
        ["entryId", "reason"]
    );
    assert!(
        schema
            .to_string()
            .contains(&format!("at most {MAX_COMMENT_CHARS} characters"))
    );
}

/// 64-bit LCG (Knuth's constants), as in the correlation tests.
struct Lcg(u64);

impl Lcg {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        usize::try_from(self.0 >> 33).unwrap() % n
    }
}

#[test]
fn random_plans_lose_no_entry_and_no_time() {
    const KEYS: &[&str] = &["DEMO-12", "DEMO-13", "DEMO-14", "OTHER-5", "nonsense"];
    for seed in 0..500 {
        let mut rng = Lcg((seed + 1_u64).wrapping_mul(2_862_933_555_777_941_757));
        let mut next_id = 1;
        let days: Vec<_> = (0..1 + rng.below(4))
            .map(|day| {
                (0..rng.below(7))
                    .map(|n| {
                        let start = format!("2026-01-{:02}T{:02}:00:00Z", 5 + day, 1 + n);
                        let ms = i64::try_from(1 + rng.below(3_000_000)).unwrap();
                        let idle = i64::try_from(rng.below(400_000)).unwrap();
                        let mut e = if rng.below(4) == 0 {
                            entry(next_id, &start, 0, 0, ms)
                        } else {
                            entry(next_id, &start, ms, idle, 0)
                        };
                        next_id += 1;
                        let keys: Vec<&str> = (0..rng.below(3))
                            .map(|i| KEYS[(rng.below(4) + i) % 4])
                            .collect();
                        e = e.keys(&keys);
                        e
                    })
                    .collect()
            })
            .collect();
        let source = source(days);
        let ids = usize::try_from(next_id).unwrap() + 2;
        let id = |rng: &mut Lcg| i64::try_from(rng.below(ids)).unwrap();
        let mut lines: Vec<PlanLine> = Vec::new();
        for _ in 0..rng.below(8) {
            let entry_ids: Vec<i64> = (0..rng.below(6)).map(|_| id(&mut rng)).collect();
            let mut line = line(&entry_ids, KEYS[rng.below(KEYS.len())], "Work");
            line.confidence = [Confidence::Low, Confidence::Medium, Confidence::High][rng.below(3)];
            lines.push(line);
        }
        let unmatched: Vec<(i64, &str)> = (0..rng.below(4)).map(|_| (id(&mut rng), "?")).collect();

        let mut drafts = vec![
            Draft::from_plan(&source, &plan(lines, &unmatched)),
            Draft::without_claude(&source),
        ];
        // Then everything unmatched by hand.
        for mut draft in drafts.clone() {
            let rest: Vec<i64> = draft.unmatched.iter().map(|u| u.entry_id).collect();
            draft.assign(&source, &rest, "DEMO-14").unwrap();
            assert_eq!(draft.unmatched, [], "seed {seed}");
            drafts.push(draft);
        }
        for (i, draft) in drafts.iter().enumerate() {
            assert_each_once(&source, draft);
            for row in &draft.rows {
                assert!(KEYS[..3].contains(&row.ticket_key.as_str()), "seed {seed}");
                let drift = row.seconds * 1000 - row.approved_ms();
                assert!((-30_000..=30_000).contains(&drift), "seed {seed}: {drift}");
                assert_eq!(row.seconds % 60, 0);
            }
            let approved: i64 = source.day_totals([]).iter().map(|d| d.approved_ms).sum();
            let in_rows: i64 = draft.rows.iter().map(DraftRow::approved_ms).sum();
            if i >= 2 {
                assert_eq!(in_rows, approved, "seed {seed}: all time before rounding");
            } else {
                assert!(in_rows <= approved, "seed {seed}");
            }
        }
    }
}
