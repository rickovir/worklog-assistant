//! The day review against a real (in-memory) store (ADR-0018, Stage 9.3): window
//! context, category rules and your recorded commits come together, and nothing is
//! written.

use chrono::{TimeDelta, Utc};
use rusqlite::types::Value;
use worklog_core::{
    ActivityDetails, ActivityStore, NewSegment, SegmentUpdate, SessionStatus, TitleState,
    local_day_bounds,
};
use worklog_correlation::{
    ActivityCategory, CategoryPattern, Confidence, DayReview, Explanation, ReviewInput,
    RuleMatchKind, SuggestedCategory, SuggestedProject, build_day_ledger, build_day_review,
};
use worklog_evidence::{ProjectId, RepositoryRef};

use crate::evidence_tests::{Fixture, at, clone_with, commit, fixture, key, sighting};

const WORKLOG: &str = "https://github.com/acme/worklog-assistant";
const EDITOR: (&str, &str) = (
    "Code.exe",
    "review.rs - worklog-assistant - Visual Studio Code",
);
const CHAT: (&str, &str) = ("Slack.exe", "general - Slack");

/// One stopped session from 09:00, five minutes per window.
fn track(f: &mut Fixture, windows: &[(&str, &str)]) {
    let store = &mut f.store;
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

fn review(f: &Fixture) -> DayReview {
    let day = local_day_bounds(at(0, 0).date_naive(), &Utc).unwrap();
    let data = f.store.day_review_data(&day).unwrap();
    let ledger = build_day_ledger(day, &data.records, TimeDelta::seconds(10), None, day.end);
    build_day_review(&ReviewInput {
        date: day.date,
        ledger: &ledger,
        activities: &data.records.activities,
        idle_periods: &data.records.idle_periods,
        contexts: &data.contexts,
        rules: &data.rules,
        evidence: data.evidence.as_deref(),
        allocations: &data.allocations,
    })
}

/// Every row of the tracking, evidence and provenance tables.
fn raw_rows(f: &Fixture) -> Vec<Vec<Value>> {
    let mut out = Vec::new();
    for table in [
        "tracking_sessions",
        "activities",
        "idle_periods",
        "evidence_items",
        "evidence_revisions",
        "evidence_state",
        "evidence_observations",
        "clone_sightings",
    ] {
        let mut stmt = f
            .store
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

/// Alpha owns the worklog-assistant repository, cloned locally.
fn alpha() -> (Fixture, ProjectId) {
    let mut f = fixture();
    let clone = clone_with(r"C:\src\worklog-assistant", &[("origin", WORKLOG)]);
    f.store.upsert_local_clone(&clone, at(8, 0)).unwrap();
    let alpha = f.store.create_project("Alpha", at(8, 0)).unwrap();
    f.store
        .link_project_repository(alpha, &RepositoryRef::Remote(key(WORKLOG)), at(8, 0))
        .unwrap();
    (f, alpha)
}

fn record_commit(f: &mut Fixture, c: char, minute: u32) {
    let clone = clone_with(r"C:\src\worklog-assistant", &[("origin", WORKLOG)]);
    f.store
        .record_commit(f.git, f.git_run, &commit(c, minute), &sighting(c, &clone))
        .unwrap();
}

fn of_project(review: &DayReview, project: ProjectId) -> &worklog_correlation::Suggestion {
    review
        .suggestions
        .iter()
        .find(|s| s.project == SuggestedProject::Resolved { project })
        .unwrap()
}

#[test]
fn a_linked_commit_raises_confidence_and_suggests_development() {
    let (mut f, alpha) = alpha();
    // Editor, editor, chat (5 min, interleaved), editor.
    track(&mut f, &[EDITOR, EDITOR, CHAT, EDITOR]);
    record_commit(&mut f, 'a', 7);

    let day = review(&f);
    assert!(day.evidence_available);
    let work = of_project(&day, alpha);
    assert_eq!(
        work.members.len(),
        3,
        "the chat in between is only interleaved"
    );
    assert_eq!(work.duration_ms, 15 * 60_000);
    assert_eq!(work.interleaved.active_ms, 5 * 60_000);
    assert_eq!(
        work.category,
        SuggestedCategory::Suggested {
            category: ActivityCategory::Development
        }
    );
    assert_eq!(work.evidence.len(), 1);
    assert_eq!(work.confidence.project, Confidence::High);
    assert_eq!(work.confidence.category, Confidence::Medium);
    assert_eq!(work.confidence.overall, Confidence::Medium);
    assert!(work.explanation.iter().any(|e| matches!(
        e,
        Explanation::EvidenceCategory {
            category: ActivityCategory::Development,
            ..
        }
    )));

    let chat = day
        .suggestions
        .iter()
        .find(|s| s.project == SuggestedProject::Unresolved)
        .unwrap();
    assert_eq!(chat.category, SuggestedCategory::Unclassified);
    assert!(
        chat.evidence.is_empty(),
        "evidence never links to another project"
    );

    assert_eq!(day.markers.len(), 1);
    assert_eq!(
        day.markers[0].suggestion_ids,
        vec![work.suggestion_id.clone()]
    );
    assert_eq!(day.totals.suggested_ms, 20 * 60_000);
}

#[test]
fn without_evidence_durations_and_members_are_the_same() {
    let (mut with, alpha) = alpha();
    track(&mut with, &[EDITOR, EDITOR, CHAT, EDITOR]);
    record_commit(&mut with, 'a', 7);
    let (mut without, _) = self::alpha();
    track(&mut without, &[EDITOR, EDITOR, CHAT, EDITOR]);

    let (a, b) = (review(&with), review(&without));
    let (sa, sb) = (of_project(&a, alpha), of_project(&b, alpha));
    assert_eq!(sa.members, sb.members);
    assert_eq!(
        sa.suggestion_id, sb.suggestion_id,
        "evidence never changes the id"
    );
    assert_eq!(sa.duration_ms, sb.duration_ms);
    assert_eq!(sb.category, SuggestedCategory::Unclassified);
    assert!(sb.explanation.contains(&Explanation::NoDevEvents));
    assert_eq!(
        sb.confidence.project,
        Confidence::High,
        "three editor atoms on one repository: no evidence needed, nothing lowered"
    );
}

#[test]
fn a_rule_and_agreeing_evidence_give_high_category_confidence() {
    let (mut f, alpha) = alpha();
    track(&mut f, &[EDITOR, EDITOR]);
    record_commit(&mut f, 'a', 3);
    f.store
        .add_category_rule(
            &CategoryPattern::new(RuleMatchKind::ProcessName, "code").unwrap(),
            ActivityCategory::Development,
            at(12, 0),
        )
        .unwrap();
    let work_review = review(&f);
    let work = of_project(&work_review, alpha);
    assert_eq!(work.confidence.category, Confidence::High);
    assert_eq!(work.confidence.project, Confidence::High);
    assert_eq!(work.confidence.overall, Confidence::High);
}

#[test]
fn reading_the_review_writes_nothing() {
    let (mut f, _) = alpha();
    track(&mut f, &[EDITOR, CHAT, EDITOR]);
    record_commit(&mut f, 'a', 2);
    let before = raw_rows(&f);
    let first = review(&f);
    let second = review(&f);
    assert_eq!(first, second, "same inputs, same review");
    assert_eq!(raw_rows(&f), before);
}

#[test]
fn an_empty_day_is_an_honest_empty_review() {
    let (f, _) = alpha();
    let day = review(&f);
    assert!(day.suggestions.is_empty());
    assert!(day.idle.is_empty());
    assert_eq!(day.totals.suggested_ms, 0);
    assert_eq!(day.ledger.observed.total_ms(), 0);
}
