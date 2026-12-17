//! Category rules (Stage 9.2): validation, matching after privacy, conflicts, and day
//! totals that partition the ledger's activity time.
mod common;

use common::*;
use worklog_core::{
    Activity, ActivityDetails, ActivityId, IdleReason, LiveSegmentKind, LiveTail, SessionId,
    SessionStatus, TitleState,
};
use worklog_correlation::{
    ActivityCategory, CategoryClassifier, CategoryPattern, CategoryRule, CategoryRuleError,
    CategoryRuleId, CategorySuggestion, RuleMatchKind, RuleOrigin, STARTER_RULES,
    UnclassifiedReason, classify_day,
};

fn rule(id: i64, kind: RuleMatchKind, pattern: &str, category: ActivityCategory) -> CategoryRule {
    CategoryRule {
        id: CategoryRuleId(id),
        pattern: CategoryPattern::new(kind, pattern).expect("valid pattern"),
        category,
        enabled: true,
        origin: RuleOrigin::User,
    }
}

fn app(id: i64, pattern: &str, category: ActivityCategory) -> CategoryRule {
    rule(id, RuleMatchKind::ProcessName, pattern, category)
}

fn keyword(id: i64, pattern: &str, category: ActivityCategory) -> CategoryRule {
    rule(id, RuleMatchKind::TitleKeyword, pattern, category)
}

fn window(process: Option<&str>, title: Option<&str>, state: TitleState) -> ActivityDetails {
    ActivityDetails {
        pid: Some(1),
        process_name: process.map(str::to_owned),
        executable_path: None,
        window_title: title.map(str::to_owned),
        title_state: state,
    }
}

fn full(process: &str, title: &str) -> ActivityDetails {
    window(Some(process), Some(title), TitleState::Full)
}

fn category_of(suggestion: &CategorySuggestion) -> Option<ActivityCategory> {
    match suggestion {
        CategorySuggestion::Classified { category, .. } => Some(*category),
        _ => None,
    }
}

#[test]
fn categories_round_trip_their_stored_text() {
    for category in ActivityCategory::ALL {
        assert_eq!(ActivityCategory::parse(category.as_str()), Some(category));
        assert_eq!(
            serde_json::to_value(category).unwrap(),
            serde_json::Value::String(category.as_str().to_owned())
        );
    }
    assert_eq!(ActivityCategory::parse("Development"), None);
    assert!(!ActivityCategory::Unclassified.is_rule_target());
    for kind in [RuleMatchKind::ProcessName, RuleMatchKind::TitleKeyword] {
        assert_eq!(RuleMatchKind::parse(kind.as_str()), Some(kind));
    }
}

#[test]
fn patterns_are_validated_and_normalized() {
    let p = |kind, v: &str| CategoryPattern::new(kind, v);
    use RuleMatchKind::{ProcessName as App, TitleKeyword as Kw};
    assert_eq!(p(App, "  Slack.EXE ").unwrap().key(), "slack");
    assert_eq!(p(App, "Slack.EXE").unwrap().value(), "Slack.EXE");
    assert_eq!(p(App, "ms-teams").unwrap().key(), "ms-teams");
    assert_eq!(p(Kw, "Sprint-Planning!").unwrap().key(), "sprint planning");
    assert_eq!(p(Kw, "PR 42").unwrap().key(), "pr 42");
    for bad in ["", "   ", r"C:\Apps\slack.exe", "apps/slack", ".exe"] {
        assert!(
            matches!(p(App, bad), Err(CategoryRuleError::InvalidPattern(_))),
            "{bad:?}"
        );
    }
    for bad in ["", "ab", "a-b", "!!", "a b"] {
        assert!(
            matches!(p(Kw, bad), Err(CategoryRuleError::InvalidPattern(_))),
            "{bad:?}"
        );
    }
    assert!(p(Kw, &"x".repeat(100)).is_ok());
    assert!(p(Kw, &"x".repeat(101)).is_err());
    // Starter rules are valid patterns and only target real categories.
    for starter in STARTER_RULES {
        assert!(CategoryPattern::new(starter.kind, starter.pattern).is_ok());
        assert!(starter.category.is_rule_target());
    }
}

#[test]
fn applications_match_ignoring_case_and_exe() {
    let c = CategoryClassifier::new(&[app(1, "Zoom", ActivityCategory::MeetingDiscussion)]);
    for name in ["zoom.exe", "Zoom.EXE", "ZOOM", "zoom"] {
        assert_eq!(
            category_of(&c.classify(&full(name, "x"))),
            Some(ActivityCategory::MeetingDiscussion),
            "{name}"
        );
    }
    for name in ["zoomit.exe", "zoom2.exe", "myzoom.exe"] {
        assert_eq!(category_of(&c.classify(&full(name, "x"))), None, "{name}");
    }
}

#[test]
fn title_keywords_match_whole_words_as_a_phrase() {
    let c = CategoryClassifier::new(&[keyword(1, "pull request", ActivityCategory::ReviewTesting)]);
    let hit = |title: &str| category_of(&c.classify(&full("chrome.exe", title))).is_some();
    assert!(hit("Fix login · Pull Request #12 · acme/api"));
    assert!(hit("pull-request review"));
    assert!(!hit("pull requests"), "not a whole word");
    assert!(!hit("request pull"), "order matters");
    assert!(!hit("pull the request"), "consecutive words");
    assert!(!hit("pullrequest"));
}

#[test]
fn rules_see_only_what_privacy_keeps() {
    let c = CategoryClassifier::new(&[
        app(1, "chrome", ActivityCategory::ResearchDocumentation),
        keyword(2, "pull request", ActivityCategory::ReviewTesting),
    ]);
    // Excluded: nothing is matched, not even the application.
    assert_eq!(
        c.classify(&window(None, None, TitleState::Excluded)),
        CategorySuggestion::Unclassified {
            reason: UnclassifiedReason::Excluded
        }
    );
    // A stale process name on an excluded row is ignored too.
    assert_eq!(
        c.classify(&window(Some("chrome.exe"), None, TitleState::Excluded)),
        CategorySuggestion::Unclassified {
            reason: UnclassifiedReason::Excluded
        }
    );
    // Redacted: the application rule still matches; the keyword cannot.
    let redacted = c.classify(&window(
        Some("chrome.exe"),
        Some("Pull Request #1"),
        TitleState::Redacted,
    ));
    assert_eq!(
        redacted,
        CategorySuggestion::Classified {
            category: ActivityCategory::ResearchDocumentation,
            rules: vec![CategoryRuleId(1)]
        }
    );
    // No title captured.
    let keyword_only =
        CategoryClassifier::new(&[keyword(2, "pull request", ActivityCategory::ReviewTesting)]);
    for state in [TitleState::Unavailable, TitleState::Redacted] {
        assert_eq!(
            keyword_only.classify(&window(Some("chrome.exe"), None, state)),
            CategorySuggestion::Unclassified {
                reason: UnclassifiedReason::NoMatch {
                    title_checked: false
                }
            }
        );
    }
}

#[test]
fn different_categories_are_a_conflict_and_nothing_is_chosen() {
    let c = CategoryClassifier::new(&[
        app(1, "chrome", ActivityCategory::ResearchDocumentation),
        keyword(2, "pull request", ActivityCategory::ReviewTesting),
        keyword(3, "review", ActivityCategory::ReviewTesting),
    ]);
    assert_eq!(
        c.classify(&full("chrome.exe", "Pull Request review")),
        CategorySuggestion::Conflict {
            categories: vec![
                ActivityCategory::ResearchDocumentation,
                ActivityCategory::ReviewTesting
            ],
            rules: vec![CategoryRuleId(1), CategoryRuleId(2), CategoryRuleId(3)],
        }
    );
    // Several rules naming the same category agree.
    assert_eq!(
        c.classify(&full("firefox.exe", "Pull Request review")),
        CategorySuggestion::Classified {
            category: ActivityCategory::ReviewTesting,
            rules: vec![CategoryRuleId(2), CategoryRuleId(3)],
        }
    );
}

#[test]
fn disabled_rules_and_no_rules_classify_nothing() {
    let mut off = app(1, "code", ActivityCategory::Development);
    off.enabled = false;
    let c = CategoryClassifier::new(&[off]);
    assert!(c.is_empty());
    assert_eq!(category_of(&c.classify(&full("code.exe", "main.rs"))), None);
    let none = CategoryClassifier::default();
    assert_eq!(
        none.classify(&full("code.exe", "main.rs")),
        CategorySuggestion::Unclassified {
            reason: UnclassifiedReason::NoMatch {
                title_checked: true
            }
        }
    );
}

fn titled(id: i64, start: &str, end: &str, process: &str, title: &str) -> Activity {
    Activity {
        details: full(process, title),
        ..activity(id, 1, start, end)
    }
}

#[test]
fn day_totals_partition_activity_time_and_leave_idle_alone() {
    let day = utc_day("2026-12-08");
    let input = records(
        vec![stopped(1, "2026-12-08T09:00:00Z", "2026-12-08T11:00:00Z")],
        vec![
            titled(
                1,
                "2026-12-08T09:00:00Z",
                "2026-12-08T09:30:00Z",
                "Code.exe",
                "main.rs",
            ),
            titled(
                2,
                "2026-12-08T09:30:00Z",
                "2026-12-08T09:45:00Z",
                "Zoom.exe",
                "Standup",
            ),
            titled(
                3,
                "2026-12-08T10:00:00Z",
                "2026-12-08T10:20:00Z",
                "chrome.exe",
                "Pull Request #1 - Code review",
            ),
            titled(
                4,
                "2026-12-08T10:20:00Z",
                "2026-12-08T10:50:00Z",
                "explorer.exe",
                "Downloads",
            ),
            Activity {
                details: window(None, None, TitleState::Excluded),
                ..activity(5, 1, "2026-12-08T10:50:00Z", "2026-12-08T11:00:00Z")
            },
        ],
        vec![idle(
            1,
            1,
            "2026-12-08T09:45:00Z",
            "2026-12-08T10:00:00Z",
            IdleReason::Inactivity,
        )],
    );
    let ledger = checked(day, &input, None, day.end);
    let rules = [
        app(1, "code", ActivityCategory::Development),
        app(2, "zoom", ActivityCategory::MeetingDiscussion),
        keyword(3, "pull request", ActivityCategory::ReviewTesting),
        keyword(4, "code", ActivityCategory::Development),
    ];
    let c = classify_day(&ledger, &input.activities, &CategoryClassifier::new(&rules));
    let of = |cat| c.categories.iter().find(|t| t.category == cat).unwrap().ms;
    assert_eq!(of(ActivityCategory::Development), 30 * MIN);
    assert_eq!(of(ActivityCategory::MeetingDiscussion), 15 * MIN);
    assert_eq!(of(ActivityCategory::ReviewTesting), 0);
    assert_eq!(c.conflict_ms, 20 * MIN, "\"Code review\" matches both");
    assert_eq!(c.unclassified_ms, 30 * MIN);
    assert_eq!(c.excluded_ms, 10 * MIN);
    assert_eq!(c.idle_ms, 15 * MIN, "idle stays visible and uncategorized");
    assert_eq!(c.activity_ms, ledger.totals.active_ms());
    let sum: i64 = c.categories.iter().map(|t| t.ms).sum();
    assert_eq!(
        sum + c.conflict_ms + c.unclassified_ms + c.excluded_ms,
        c.activity_ms
    );
    assert_eq!(c.categories.len(), 6, "every rule target, including zeros");
    // Time per rule: rule 4 matched the editor title and the review title.
    let rule_ms = |id| {
        c.rules
            .iter()
            .find(|r| r.rule_id == CategoryRuleId(id))
            .unwrap()
            .ms
    };
    assert_eq!(rule_ms(1), 30 * MIN);
    assert_eq!(rule_ms(3), 20 * MIN);
    assert_eq!(rule_ms(4), 20 * MIN);
    assert_eq!(c.activities.len(), 5);
}

#[test]
fn the_live_tail_takes_the_category_of_the_activity_it_extends() {
    let day = utc_day("2026-12-08");
    let mut running = session(1, "2026-12-08T09:00:00Z", None, SessionStatus::Active);
    running.last_heartbeat_at = utc("2026-12-08T09:10:00Z");
    let input = records(
        vec![running],
        vec![titled(
            1,
            "2026-12-08T09:00:00Z",
            "2026-12-08T09:10:00Z",
            "Zoom.exe",
            "Call",
        )],
        vec![],
    );
    let tail = LiveTail {
        session_id: SessionId(1),
        open_segment: Some((LiveSegmentKind::Activity, utc("2026-12-08T09:00:00Z"))),
    };
    let ledger = checked(day, &input, Some(tail), utc("2026-12-08T09:15:00Z"));
    let c = classify_day(
        &ledger,
        &input.activities,
        &CategoryClassifier::new(&[app(1, "zoom", ActivityCategory::MeetingDiscussion)]),
    );
    assert_eq!(c.activities[0].activity_id, ActivityId(1));
    assert_eq!(c.activities[0].ms, 15 * MIN);
    assert_eq!(
        c.categories
            .iter()
            .find(|t| t.category == ActivityCategory::MeetingDiscussion)
            .unwrap()
            .ms,
        15 * MIN
    );
}

#[test]
fn random_days_always_partition_activity_time() {
    let mut rng = Lcg::new(0x5eed_9202);
    let rules = [
        app(1, "code", ActivityCategory::Development),
        app(2, "chrome", ActivityCategory::ResearchDocumentation),
    ];
    let classifier = CategoryClassifier::new(&rules);
    let overlapping = Shape {
        cross_session_overlap: 30,
        within_session_overlap: 10,
        ..Shape::CLEAN
    };
    for round in 0..200 {
        let day = utc_day("2026-12-08");
        let shape = if round % 2 == 0 {
            Shape::CLEAN
        } else {
            overlapping
        };
        let input = random_day(&mut rng, day, shape);
        let ledger = ledger(day, &input);
        let c = classify_day(&ledger, &input.activities, &classifier);
        let sum: i64 = c.categories.iter().map(|t| t.ms).sum();
        assert_eq!(
            sum + c.conflict_ms + c.unclassified_ms + c.excluded_ms,
            c.activity_ms
        );
        assert_eq!(c.activity_ms, ledger.totals.active_ms());
        assert_eq!(c.idle_ms, ledger.totals.idle_ms());
    }
}

#[test]
fn rules_and_suggestions_serialize_as_the_frontend_expects() {
    let json =
        serde_json::to_value(keyword(7, "Pull Request", ActivityCategory::ReviewTesting)).unwrap();
    assert_eq!(
        json,
        serde_json::json!({
            "id": 7,
            "pattern": { "kind": "title_keyword", "value": "Pull Request", "key": "pull request" },
            "category": "review_testing",
            "enabled": true,
            "origin": "user"
        })
    );
    let conflict = CategorySuggestion::Conflict {
        categories: vec![ActivityCategory::Development, ActivityCategory::OtherWork],
        rules: vec![CategoryRuleId(1), CategoryRuleId(2)],
    };
    assert_eq!(
        serde_json::to_value(conflict).unwrap(),
        serde_json::json!({
            "status": "conflict",
            "categories": ["development", "other_work"],
            "rules": [1, 2]
        })
    );
}
