//! Accepting and rejecting suggestions (ADR-0018, Stage 9.5) against a real
//! (in-memory) store: only what is suggested now can be decided, and undoing works.

use chrono::TimeDelta;
use worklog_core::ActivityId;
use worklog_correlation::{
    ActivityCategory, AllocationOrigin, AllocationStatus, CategoryPattern, DayReview, RowRef,
    RuleMatchKind, Slice, SliceReading, SuggestedProject, UnobservedRange,
};
use worklog_evidence::{AliasKind, ProjectAlias, ProjectId};

use crate::allocation_tests::{Fixture, Seg, actions, fixture, now, t, tracked_rows};
use crate::allocations::{AllocationEdit, AllocationError, Split};
use crate::day_decisions::{EntryFields, ReviewDay};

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

// ----- Stage 9.6: entries you make yourself, and editing them -------------------------

fn fields(f: &Fixture) -> EntryFields {
    EntryFields {
        project: Some(f.project),
        category: Some(ActivityCategory::MeetingDiscussion),
        note: Some("  standup  ".into()),
    }
}

fn range(f: &Fixture, row: usize, from: i64, to: i64) -> Slice {
    Slice {
        source: f.rows[row],
        start: t(from),
        end: t(to),
    }
}

#[test]
fn chosen_activity_and_idle_time_is_allocated_with_a_basis_read_here() {
    let mut f = fixture(&[Seg::Work, Seg::Idle], false);
    let before = tracked_rows(&f);
    let chosen = [range(&f, 0, 2, 8), range(&f, 1, 10, 20)];
    let id = f
        .store
        .allocate_ranges(&day(&f), &chosen, &fields(&f))
        .unwrap();
    let stored = f.store.allocation(id).unwrap().unwrap();
    assert_eq!(stored.origin, AllocationOrigin::Manual);
    assert_eq!(stored.status, AllocationStatus::Draft);
    assert_eq!(
        stored.note.as_deref(),
        Some("standup"),
        "the note is trimmed"
    );
    assert_eq!(stored.slices, chosen.to_vec());
    assert_eq!(stored.basis.slices.len(), 2);
    assert!(matches!(
        stored.basis.slices[0].reading,
        SliceReading::Activity { .. }
    ));
    assert!(matches!(
        stored.basis.slices[1].reading,
        SliceReading::Idle { .. }
    ));
    assert_eq!(actions(&f, id), ["create"]);
    assert_eq!(tracked_rows(&f), before, "activity rows are only read");

    let after = review(&f);
    assert_eq!(after.totals.allocated_activity_ms, 6 * 60_000);
    assert_eq!(after.totals.allocated_idle_ms, 10 * 60_000);
    assert_eq!(after.totals.unobserved_manual_ms, 0);
    assert!(after.allocations[0].changes.is_empty());

    // The same time again.
    assert!(matches!(
        f.store
            .allocate_ranges(&day(&f), &[range(&f, 0, 5, 9)], &fields(&f)),
        Err(AllocationError::Overlap)
    ));
}

#[test]
fn chosen_ranges_are_checked_against_the_stored_rows() {
    let mut f = fixture(&[Seg::Work], false);
    let unknown = Slice {
        source: RowRef::Activity(ActivityId(9_999)),
        start: t(0),
        end: t(5),
    };
    assert!(matches!(
        f.store.allocate_ranges(&day(&f), &[unknown], &fields(&f)),
        Err(AllocationError::SourceMissing)
    ));
    assert!(matches!(
        f.store
            .allocate_ranges(&day(&f), &[range(&f, 0, 5, 15)], &fields(&f)),
        Err(AllocationError::OutsideSource)
    ));
    assert!(matches!(
        f.store.allocate_ranges(&day(&f), &[], &fields(&f)),
        Err(AllocationError::Invalid(_))
    ));
    let nothing = EntryFields {
        note: Some("only a note".into()),
        ..EntryFields::default()
    };
    assert!(matches!(
        f.store
            .allocate_ranges(&day(&f), &[range(&f, 0, 0, 5)], &nothing),
        Err(AllocationError::Invalid(_))
    ));
    let long = EntryFields {
        note: Some("x".repeat(2001)),
        ..fields(&f)
    };
    assert!(matches!(
        f.store
            .allocate_ranges(&day(&f), &[range(&f, 0, 0, 5)], &long),
        Err(AllocationError::Invalid(_))
    ));
    let archived = f.store.create_project("Old", now()).unwrap();
    f.store.set_project_archived(archived, true, now()).unwrap();
    let old = EntryFields {
        project: Some(archived),
        ..fields(&f)
    };
    assert!(matches!(
        f.store
            .allocate_ranges(&day(&f), &[range(&f, 0, 0, 5)], &old),
        Err(AllocationError::ProjectArchived)
    ));
    assert!(review(&f).allocations.is_empty(), "nothing was written");
}

#[test]
fn time_of_the_running_session_cannot_be_chosen() {
    let mut f = fixture(&[Seg::Work], true);
    assert!(matches!(
        f.store
            .allocate_ranges(&day(&f), &[range(&f, 0, 0, 5)], &fields(&f)),
        Err(AllocationError::SessionActive)
    ));
}

#[test]
fn unobserved_time_is_added_apart_from_observed_time() {
    let mut f = fixture(&[Seg::Work], false);
    let meeting = UnobservedRange {
        start: t(30),
        end: t(75),
    };
    let id = f
        .store
        .add_unobserved_time(&day(&f), meeting, &fields(&f))
        .unwrap();
    let stored = f.store.allocation(id).unwrap().unwrap();
    assert_eq!(stored.origin, AllocationOrigin::UnobservedManual);
    assert_eq!(stored.unobserved, Some(meeting));
    assert!(stored.basis.slices.is_empty());
    let after = review(&f);
    assert_eq!(after.totals.unobserved_manual_ms, 45 * 60_000);
    assert_eq!(after.totals.allocated_activity_ms, 0);
    assert_eq!(after.ledger.observed.activity_ms, 10 * 60_000);

    let recorded = UnobservedRange {
        start: t(5),
        end: t(20),
    };
    assert!(matches!(
        f.store.add_unobserved_time(&day(&f), recorded, &fields(&f)),
        Err(AllocationError::ObservedTime)
    ));
    let next_day = UnobservedRange {
        start: f.day.end - TimeDelta::minutes(10),
        end: f.day.end + TimeDelta::minutes(10),
    };
    assert!(matches!(
        f.store.add_unobserved_time(&day(&f), next_day, &fields(&f)),
        Err(AllocationError::OutsideDay(_))
    ));
    let backwards = UnobservedRange {
        start: t(90),
        end: t(80),
    };
    assert!(matches!(
        f.store
            .add_unobserved_time(&day(&f), backwards, &fields(&f)),
        Err(AllocationError::Invalid(_))
    ));
}

#[test]
fn an_entry_can_be_edited_split_merged_approved_and_reopened() {
    let mut f = fixture(&[Seg::Work, Seg::Work], false);
    let id = f
        .store
        .allocate_ranges(
            &day(&f),
            &[range(&f, 0, 0, 10), range(&f, 1, 10, 20)],
            &fields(&f),
        )
        .unwrap();
    // Reclassify, and clear the note.
    let edit = AllocationEdit {
        project: Some(None),
        category: Some(Some(ActivityCategory::Unclassified)),
        note: Some(None),
    };
    f.store.edit_allocation(id, &edit, now()).unwrap();
    let edited = f.store.allocation(id).unwrap().unwrap();
    assert_eq!(edited.category, Some(ActivityCategory::Unclassified));
    assert_eq!(edited.project, None);
    assert_eq!(edited.note, None);

    // Split by a chosen range, then merge back.
    let second = edited.slices[1];
    let new = f
        .store
        .split_allocation(id, &Split::Slices(vec![second]), now())
        .unwrap();
    assert_eq!(f.store.allocation(new).unwrap().unwrap().slices, [second]);
    f.store.merge_allocations(id, &[new], now()).unwrap();
    assert!(f.store.allocation(new).unwrap().is_none());
    // Split at a time inside a range.
    let late = f
        .store
        .split_allocation(id, &Split::At(t(15)), now())
        .unwrap();
    assert_eq!(
        f.store.allocation(late).unwrap().unwrap().observed_ms(),
        5 * 60_000
    );

    // Approve both at once; an approved entry is read-only until reopened.
    f.store.approve_allocations(&[id, late], now()).unwrap();
    assert!(matches!(
        f.store
            .edit_allocation(id, &AllocationEdit::default(), now()),
        Err(AllocationError::Approved)
    ));
    f.store.reopen_allocation(id, now()).unwrap();
    f.store.reject_allocation(id, now()).unwrap();
    assert_eq!(
        actions(&f, id),
        [
            "create", "edit", "split", "merge", "split", "approve", "reopen", "reject"
        ]
    );
    assert_eq!(actions(&f, late), ["split", "approve"]);
}

#[test]
fn a_new_entry_never_inherits_the_history_of_a_removed_one() {
    let mut f = fixture(&[Seg::Work], false);
    let first = f
        .store
        .allocate_ranges(&day(&f), &[range(&f, 0, 0, 5)], &fields(&f))
        .unwrap();
    f.store.delete_allocation(first, now()).unwrap();
    let second = f
        .store
        .allocate_ranges(&day(&f), &[range(&f, 0, 0, 5)], &fields(&f))
        .unwrap();
    assert_ne!(second, first, "the highest id is not reused after an undo");
    assert_eq!(actions(&f, second), ["create"]);
    assert_eq!(actions(&f, first), ["create", "delete_draft"]);
}
