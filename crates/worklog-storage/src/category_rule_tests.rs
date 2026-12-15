//! Category rules against a real (in-memory) store (ADR-0018, Stage 9.2): validation,
//! the opt-in starter set, privacy, and that activity rows never change.

use chrono::{DateTime, TimeDelta, Utc};
use rusqlite::types::Value;
use worklog_core::{
    ActivityDetails, ActivityStore, MatchKind, NewSegment, PrivacyAction, PrivacyRule,
    SegmentUpdate, SessionStatus, TitleState, local_day_bounds,
};
use worklog_correlation::{
    ActivityCategory, CategoryPattern, CategoryRuleError, CategorySuggestion, DayCategories,
    RuleMatchKind, RuleOrigin, STARTER_RULES, UnclassifiedReason, build_day_ledger, classify_day,
};

use crate::category_rules::CategoryRuleStoreError;
use crate::evidence_tests::at;
use crate::store::SqliteStore;

fn pattern(kind: RuleMatchKind, value: &str) -> CategoryPattern {
    CategoryPattern::new(kind, value).unwrap()
}

fn process(value: &str) -> CategoryPattern {
    pattern(RuleMatchKind::ProcessName, value)
}

fn keyword(value: &str) -> CategoryPattern {
    pattern(RuleMatchKind::TitleKeyword, value)
}

/// One stopped session from 09:00 with five-minute activities, one per window.
fn track(store: &mut SqliteStore, windows: &[(&str, &str)]) {
    let start = at(9, 0);
    let session = store.start_session(start).unwrap();
    let mut prev = None;
    let mut t = start;
    for (process, title) in windows {
        let details = ActivityDetails {
            pid: Some(7),
            process_name: Some((*process).into()),
            executable_path: Some(format!(r"C:\Apps\{process}")),
            window_title: Some((*title).into()),
            title_state: TitleState::Full,
        };
        prev = store
            .apply_update(&SegmentUpdate {
                session_id: session.id,
                heartbeat_at: t,
                extend: prev.map(|p| (p, t)),
                discard: None,
                open: Some((NewSegment::Activity(details), t)),
            })
            .unwrap();
        t += TimeDelta::minutes(5);
    }
    store
        .finish_session(session.id, t, SessionStatus::Stopped, prev.map(|p| (p, t)))
        .unwrap();
}

fn categories(store: &SqliteStore) -> DayCategories {
    let day = local_day_bounds(at(0, 0).date_naive(), &Utc).unwrap();
    let records = store.day_records(day.start, day.end).unwrap();
    let ledger = build_day_ledger(day, &records, TimeDelta::seconds(10), None, day.end);
    classify_day(
        &ledger,
        &records.activities,
        &store.category_classifier().unwrap(),
    )
}

fn minutes(day: &DayCategories, category: ActivityCategory) -> i64 {
    day.categories
        .iter()
        .find(|c| c.category == category)
        .map(|c| c.ms / 60_000)
        .unwrap()
}

fn raw_tracking_rows(store: &SqliteStore) -> Vec<Vec<Value>> {
    let mut out = Vec::new();
    for table in ["tracking_sessions", "activities", "idle_periods"] {
        let mut stmt = store
            .conn
            .prepare(&format!("SELECT * FROM {table} ORDER BY 1"))
            .unwrap();
        let n = stmt.column_count();
        let rows = stmt
            .query_map([], |row| {
                (0..n)
                    .map(|i| row.get::<_, Value>(i))
                    .collect::<Result<Vec<_>, _>>()
            })
            .unwrap();
        out.extend(rows.map(Result::unwrap));
    }
    out
}

const NOW: fn() -> DateTime<Utc> = || at(12, 0);

#[test]
fn rules_are_added_listed_changed_and_removed() {
    let mut store = SqliteStore::open_in_memory().unwrap();
    assert!(store.category_rules().unwrap().is_empty());
    assert!(store.category_classifier().unwrap().is_empty());

    let zoom = store
        .add_category_rule(&process("Zoom"), ActivityCategory::MeetingDiscussion, NOW())
        .unwrap();
    let docs = store
        .add_category_rule(
            &keyword("API docs"),
            ActivityCategory::ResearchDocumentation,
            NOW(),
        )
        .unwrap();
    let rules = store.category_rules().unwrap();
    assert_eq!(rules.len(), 2);
    assert_eq!(rules[0].id, zoom);
    assert_eq!(rules[0].pattern.value(), "Zoom");
    assert_eq!(rules[0].pattern.key(), "zoom");
    assert!(rules[0].enabled);
    assert_eq!(rules[0].origin, RuleOrigin::User);
    assert_eq!(rules[1].pattern.key(), "api docs");

    store.set_category_rule_enabled(zoom, false, NOW()).unwrap();
    store
        .set_category_rule_category(docs, ActivityCategory::PlanningCoordination, NOW())
        .unwrap();
    let rules = store.category_rules().unwrap();
    assert!(!rules[0].enabled);
    assert_eq!(rules[1].category, ActivityCategory::PlanningCoordination);

    store.remove_category_rule(zoom).unwrap();
    assert_eq!(store.category_rules().unwrap().len(), 1);
    assert!(matches!(
        store.remove_category_rule(zoom),
        Err(CategoryRuleStoreError::NotFound)
    ));
    assert!(matches!(
        store.set_category_rule_enabled(zoom, true, NOW()),
        Err(CategoryRuleStoreError::NotFound)
    ));
}

#[test]
fn the_same_application_or_keyword_cannot_have_two_rules() {
    let mut store = SqliteStore::open_in_memory().unwrap();
    store
        .add_category_rule(
            &process("slack.exe"),
            ActivityCategory::MeetingDiscussion,
            NOW(),
        )
        .unwrap();
    for same in ["Slack", "SLACK.EXE", " slack "] {
        assert!(matches!(
            store.add_category_rule(&process(same), ActivityCategory::OtherWork, NOW()),
            Err(CategoryRuleStoreError::Duplicate(_))
        ));
    }
    store
        .add_category_rule(
            &keyword("Sprint planning"),
            ActivityCategory::PlanningCoordination,
            NOW(),
        )
        .unwrap();
    assert!(matches!(
        store.add_category_rule(
            &keyword("sprint-PLANNING"),
            ActivityCategory::OtherWork,
            NOW()
        ),
        Err(CategoryRuleStoreError::Duplicate(_))
    ));
    // The same text as a different kind is a different rule.
    store
        .add_category_rule(&keyword("slack"), ActivityCategory::OtherWork, NOW())
        .unwrap();
}

#[test]
fn unclassified_is_never_the_target_of_a_rule() {
    let mut store = SqliteStore::open_in_memory().unwrap();
    assert!(matches!(
        store.add_category_rule(&process("code"), ActivityCategory::Unclassified, NOW()),
        Err(CategoryRuleStoreError::Invalid(
            CategoryRuleError::InvalidCategory
        ))
    ));
    let id = store
        .add_category_rule(&process("code"), ActivityCategory::Development, NOW())
        .unwrap();
    assert!(matches!(
        store.set_category_rule_category(id, ActivityCategory::Unclassified, NOW()),
        Err(CategoryRuleStoreError::Invalid(_))
    ));
    // The schema refuses it too.
    let err = store.conn.execute(
        "INSERT INTO activity_category_rules
             (match_kind, pattern, match_key, category, enabled, origin, created_at, updated_at)
         VALUES ('process_name', 'x', 'x', 'unclassified', 1, 'user', 0, 0)",
        [],
    );
    assert!(err.is_err());
}

#[test]
fn starter_rules_are_added_only_on_request_and_switched_off() {
    let mut store = SqliteStore::open_in_memory().unwrap();
    assert!(
        store.category_rules().unwrap().is_empty(),
        "nothing by default"
    );
    assert_eq!(
        store.missing_starter_category_rules().unwrap(),
        STARTER_RULES.len()
    );

    // A rule you already have for Slack is kept as it is.
    store
        .add_category_rule(&process("Slack"), ActivityCategory::OtherWork, NOW())
        .unwrap();
    assert_eq!(
        store.missing_starter_category_rules().unwrap(),
        STARTER_RULES.len() - 1
    );
    let added = store.add_starter_category_rules(NOW()).unwrap();
    assert_eq!(added, STARTER_RULES.len() - 1);
    assert_eq!(store.missing_starter_category_rules().unwrap(), 0);
    assert_eq!(
        store.add_starter_category_rules(NOW()).unwrap(),
        0,
        "idempotent"
    );

    let rules = store.category_rules().unwrap();
    let slack = rules.iter().find(|r| r.pattern.key() == "slack").unwrap();
    assert_eq!(
        (slack.category, slack.enabled, slack.origin),
        (ActivityCategory::OtherWork, true, RuleOrigin::User)
    );
    let starters: Vec<_> = rules
        .iter()
        .filter(|r| r.origin == RuleOrigin::Starter)
        .collect();
    assert_eq!(starters.len(), STARTER_RULES.len() - 1);
    assert!(
        starters.iter().all(|r| !r.enabled),
        "starter rules are added switched off"
    );

    // Switched off, they classify nothing.
    track(
        &mut store,
        &[
            ("Zoom.exe", "Zoom Meeting"),
            ("chrome.exe", "Pull Request #4 · acme/api"),
        ],
    );
    let day = categories(&store);
    assert_eq!(minutes(&day, ActivityCategory::MeetingDiscussion), 0);
    assert_eq!(minutes(&day, ActivityCategory::ReviewTesting), 0);
    assert_eq!(day.unclassified_ms, 10 * 60_000);
}

#[test]
fn a_day_is_classified_by_enabled_rules_only_and_conflicts_stay_undecided() {
    let mut store = SqliteStore::open_in_memory().unwrap();
    track(
        &mut store,
        &[
            ("Zoom.exe", "Zoom Meeting"),
            ("chrome.exe", "Fix login · Pull Request #12 · acme/api"),
            ("Code.exe", "main.rs - api - Visual Studio Code"),
            ("chrome.exe", "Sprint planning board"),
            ("explorer.exe", "Downloads"),
        ],
    );
    store
        .add_category_rule(&process("zoom"), ActivityCategory::MeetingDiscussion, NOW())
        .unwrap();
    store
        .add_category_rule(
            &keyword("pull request"),
            ActivityCategory::ReviewTesting,
            NOW(),
        )
        .unwrap();
    store
        .add_category_rule(&process("code"), ActivityCategory::Development, NOW())
        .unwrap();
    let planning = store
        .add_category_rule(
            &keyword("sprint planning"),
            ActivityCategory::PlanningCoordination,
            NOW(),
        )
        .unwrap();
    // A rule that also matches the planning window with another category.
    store
        .add_category_rule(&keyword("board"), ActivityCategory::OtherWork, NOW())
        .unwrap();

    let day = categories(&store);
    assert_eq!(minutes(&day, ActivityCategory::MeetingDiscussion), 5);
    assert_eq!(minutes(&day, ActivityCategory::ReviewTesting), 5);
    assert_eq!(minutes(&day, ActivityCategory::Development), 5);
    assert_eq!(minutes(&day, ActivityCategory::PlanningCoordination), 0);
    assert_eq!(
        day.conflict_ms,
        5 * 60_000,
        "two categories: nothing is chosen"
    );
    assert_eq!(day.unclassified_ms, 5 * 60_000, "explorer matches no rule");
    assert_eq!(day.activity_ms, 25 * 60_000);
    assert!(matches!(
        day.activities[4].suggestion,
        CategorySuggestion::Unclassified {
            reason: UnclassifiedReason::NoMatch {
                title_checked: true
            }
        }
    ));

    // Switching a rule off changes the next read.
    store
        .set_category_rule_enabled(planning, false, NOW())
        .unwrap();
    let day = categories(&store);
    assert_eq!(day.conflict_ms, 0);
    assert_eq!(minutes(&day, ActivityCategory::OtherWork), 5);
}

#[test]
fn rules_see_only_what_privacy_keeps() {
    let mut store = SqliteStore::open_in_memory().unwrap();
    track(
        &mut store,
        &[
            ("Zoom.exe", "Zoom Meeting"),
            ("chrome.exe", "Pull Request #4 · acme/api"),
        ],
    );
    store
        .add_category_rule(&process("zoom"), ActivityCategory::MeetingDiscussion, NOW())
        .unwrap();
    store
        .add_category_rule(
            &keyword("pull request"),
            ActivityCategory::ReviewTesting,
            NOW(),
        )
        .unwrap();
    assert_eq!(
        minutes(&categories(&store), ActivityCategory::ReviewTesting),
        5
    );

    // A later redact rule hides the title: the keyword no longer matches.
    store
        .add_privacy_rule(
            &PrivacyRule::new(MatchKind::ProcessName, "chrome", PrivacyAction::RedactTitle)
                .unwrap(),
            NOW(),
        )
        .unwrap();
    // A later exclude rule hides Zoom entirely: nothing is matched.
    store
        .add_privacy_rule(
            &PrivacyRule::new(MatchKind::ProcessName, "zoom", PrivacyAction::Exclude).unwrap(),
            NOW(),
        )
        .unwrap();
    let day = categories(&store);
    assert_eq!(minutes(&day, ActivityCategory::ReviewTesting), 0);
    assert_eq!(minutes(&day, ActivityCategory::MeetingDiscussion), 0);
    assert_eq!(day.excluded_ms, 5 * 60_000);
    assert_eq!(day.unclassified_ms, 5 * 60_000);
    assert!(day.activities.iter().any(|a| matches!(
        a.suggestion,
        CategorySuggestion::Unclassified {
            reason: UnclassifiedReason::NoMatch {
                title_checked: false
            }
        }
    )));
}

#[test]
fn rule_changes_never_touch_tracking_rows() {
    let mut store = SqliteStore::open_in_memory().unwrap();
    track(
        &mut store,
        &[("Zoom.exe", "Zoom Meeting"), ("Code.exe", "main.rs")],
    );
    let before = raw_tracking_rows(&store);
    let id = store
        .add_category_rule(&process("zoom"), ActivityCategory::MeetingDiscussion, NOW())
        .unwrap();
    store.add_starter_category_rules(NOW()).unwrap();
    store.set_category_rule_enabled(id, false, NOW()).unwrap();
    store
        .set_category_rule_category(id, ActivityCategory::OtherWork, NOW())
        .unwrap();
    let _ = categories(&store);
    store.remove_category_rule(id).unwrap();
    assert_eq!(raw_tracking_rows(&store), before);
}
