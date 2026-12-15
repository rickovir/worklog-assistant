//! Accepting and rejecting suggestions (ADR-0018, Stage 9.5) against a real
//! (in-memory) store: only what is suggested now can be decided, and undoing works.

use chrono::TimeDelta;
use worklog_correlation::{
    ActivityCategory, AllocationOrigin, AllocationStatus, CategoryPattern, DayReview,
    RuleMatchKind, SuggestedProject,
};
use worklog_evidence::{AliasKind, ProjectAlias, ProjectId};

use crate::allocation_tests::{Fixture, Seg, actions, fixture, now, tracked_rows};
use crate::allocations::AllocationError;
use crate::day_decisions::ReviewDay;

fn day(f: &Fixture) -> ReviewDay {
    ReviewDay {
        day: f.day,
        time_zone: "Europe/Amsterdam".into(),
        utc_offset_minutes: 60,
        gap_threshold: TimeDelta::seconds(10),
        live: None,
        now: now(),
    }
}

fn review(f: &Fixture) -> DayReview {
    f.store.review_day(&day(f)).unwrap()
}

/// Code.exe is development, by your rule.
fn with_rule(f: &mut Fixture) {
    let pattern = CategoryPattern::new(RuleMatchKind::ProcessName, "Code.exe").unwrap();
    f.store
        .add_category_rule(&pattern, ActivityCategory::Development, now())
        .unwrap();
}

/// Every row points at `project` by your manual assignment.
fn assigned(f: &mut Fixture, project: ProjectId) {
    for row in f.rows.clone() {
        if let worklog_correlation::RowRef::Activity(id) = row {
            f.store.set_activity_project(id, project, now()).unwrap();
        }
    }
}

#[test]
fn accepting_stores_what_is_suggested_now() {
    let mut f = fixture(&[Seg::Work, Seg::Work], false);
    with_rule(&mut f);
    let project = f.project;
    assigned(&mut f, project);
    let before = tracked_rows(&f);
    let first = review(&f);
    assert_eq!(first.suggestions.len(), 1);
    let s = first.suggestions[0].clone();

    let id = f
        .store
        .accept_suggestion(&day(&f), &s.suggestion_id, None)
        .unwrap();
    let stored = f.store.allocation(id).unwrap().unwrap();
    assert_eq!(stored.status, AllocationStatus::Draft);
    assert_eq!(stored.origin, AllocationOrigin::Suggestion);
    assert_eq!(
        stored.suggestion_id.as_deref(),
        Some(s.suggestion_id.as_str())
    );
    assert_eq!(stored.project, Some(f.project));
    assert_eq!(stored.category, Some(ActivityCategory::Development));
    assert_eq!(stored.observed_ms(), s.duration_ms);
    assert_eq!(stored.time_zone, "Europe/Amsterdam");
    assert_eq!(stored.utc_offset_minutes, 60);
    assert_eq!(actions(&f, id), ["create"]);
    assert_eq!(tracked_rows(&f), before, "activity rows are only read");

    let after = review(&f);
    assert!(
        after.suggestions.is_empty(),
        "accepted time is no longer suggested"
    );
    assert_eq!(after.totals.allocated_activity_ms, s.duration_ms);
    assert!(after.allocations[0].changes.is_empty());

    // The same id again: it is no longer suggested.
    assert!(matches!(
        f.store.accept_suggestion(&day(&f), &s.suggestion_id, None),
        Err(AllocationError::Invalid(_))
    ));
    // Undo.
    f.store.delete_allocation(id, now()).unwrap();
    assert_eq!(review(&f).suggestions[0].suggestion_id, s.suggestion_id);
}

#[test]
fn an_unknown_or_changed_suggestion_is_refused() {
    let mut f = fixture(&[Seg::Work], false);
    with_rule(&mut f);
    let id = review(&f).suggestions[0].suggestion_id.clone();
    assert!(matches!(
        f.store.accept_suggestion(&day(&f), &"c".repeat(64), None),
        Err(AllocationError::Invalid(_))
    ));
    // Assigning the activity changes the suggestion's key, so its id.
    let project = f.project;
    assigned(&mut f, project);
    assert!(matches!(
        f.store.accept_suggestion(&day(&f), &id, None),
        Err(AllocationError::Invalid(_))
    ));
}

#[test]
fn nothing_is_accepted_without_a_project_or_category_but_it_can_be_rejected() {
    let mut f = fixture(&[Seg::Work], false);
    let s = review(&f).suggestions[0].clone();
    assert_eq!(s.project, SuggestedProject::Unresolved);
    assert!(matches!(
        f.store.accept_suggestion(&day(&f), &s.suggestion_id, None),
        Err(AllocationError::Invalid(_))
    ));
    // Choosing a project is only for several candidates.
    assert!(matches!(
        f.store
            .accept_suggestion(&day(&f), &s.suggestion_id, Some(f.project)),
        Err(AllocationError::Invalid(_))
    ));
    let rejected = f
        .store
        .reject_suggestion_by_id(&day(&f), &s.suggestion_id)
        .unwrap();
    assert_eq!(actions(&f, rejected), ["reject"]);
    let after = review(&f);
    assert!(after.suggestions[0].rejected);
    assert_eq!(after.totals.allocated_activity_ms, 0);
    assert!(matches!(
        f.store.reject_suggestion_by_id(&day(&f), &s.suggestion_id),
        Err(AllocationError::Invalid(_))
    ));
    assert!(matches!(
        f.store.accept_suggestion(&day(&f), &s.suggestion_id, None),
        Err(AllocationError::Invalid(_))
    ));
    // Undo the rejection: deleting the rejected entry.
    f.store.delete_allocation(rejected, now()).unwrap();
    assert!(!review(&f).suggestions[0].rejected);
}

#[test]
fn one_of_several_candidate_projects_can_be_chosen() {
    let mut f = fixture(&[Seg::Work], false);
    with_rule(&mut f);
    let beta = f.store.create_project("Beta", now()).unwrap();
    let alias = ProjectAlias::new(AliasKind::TitleKeyword, "secret plan").unwrap();
    f.store.add_project_alias(f.project, &alias, now()).unwrap();
    f.store.add_project_alias(beta, &alias, now()).unwrap();
    let s = review(&f).suggestions[0].clone();
    let SuggestedProject::Ambiguous { projects } = &s.project else {
        panic!("expected candidates, got {:?}", s.project)
    };
    assert!(projects.contains(&beta));
    assert!(matches!(
        f.store
            .accept_suggestion(&day(&f), &s.suggestion_id, Some(ProjectId(99))),
        Err(AllocationError::Invalid(_))
    ));
    let id = f
        .store
        .accept_suggestion(&day(&f), &s.suggestion_id, Some(beta))
        .unwrap();
    let stored = f.store.allocation(id).unwrap().unwrap();
    assert_eq!(stored.project, Some(beta));
    assert_eq!(stored.origin, AllocationOrigin::SuggestionEdited);
}

#[test]
fn the_running_session_cannot_be_decided() {
    let mut f = fixture(&[Seg::Work], true);
    with_rule(&mut f);
    let s = review(&f).suggestions[0].clone();
    assert!(matches!(
        f.store.accept_suggestion(&day(&f), &s.suggestion_id, None),
        Err(AllocationError::SessionActive)
    ));
}
