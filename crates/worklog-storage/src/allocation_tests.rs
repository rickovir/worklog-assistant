//! Your worklog decisions against a real (in-memory) store (ADR-0018, Stage 9.4):
//! validation inside the write transaction, the audit log, the delete-project guard,
//! and the day review reading them. Activity, idle and evidence rows are never changed.

use chrono::{DateTime, TimeDelta, Utc};
use rusqlite::types::Value;
use worklog_core::{
    ActivityDetails, ActivityStore, DayWindow, IdleReason, NewSegment, OpenSegment, SegmentUpdate,
    SessionStatus, TitleState, local_day_bounds,
};
use worklog_correlation::{
    ActivityCategory, AllocationChange, AllocationId, AllocationOrigin, AllocationStatus,
    DayReview, ReviewInput, RowRef, Slice, SliceReader, SuggestedProject, UnobservedRange,
    build_day_ledger, build_day_review,
};
use worklog_evidence::ProjectId;

use crate::allocations::{AllocationEdit, AllocationError, AllocationSource, NewAllocation, Split};
use crate::evidence_tests::at;
use crate::projects::ProjectError;
use crate::store::SqliteStore;

pub(crate) enum Seg {
    Work,
    Idle,
}

pub(crate) struct Fixture {
    pub(crate) store: SqliteStore,
    pub(crate) day: DayWindow,
    pub(crate) project: ProjectId,
    /// The rows, ten minutes each from 09:00.
    pub(crate) rows: Vec<RowRef>,
}

pub(crate) fn now() -> DateTime<Utc> {
    at(20, 0)
}

pub(crate) fn t(minutes: i64) -> DateTime<Utc> {
    at(9, 0) + TimeDelta::minutes(minutes)
}

/// One session from 09:00, ten minutes per segment; stopped unless `running`.
pub(crate) fn fixture(segments: &[Seg], running: bool) -> Fixture {
    let mut store = SqliteStore::open_in_memory().unwrap();
    let project = store.create_project("Alpha", at(8, 0)).unwrap();
    let session = store.start_session(t(0)).unwrap();
    let mut prev: Option<OpenSegment> = None;
    let mut rows = Vec::new();
    for (i, seg) in segments.iter().enumerate() {
        let start = t(10 * i64::try_from(i).unwrap());
        let open = match seg {
            Seg::Work => NewSegment::Activity(ActivityDetails {
                pid: Some(7),
                process_name: Some("Code.exe".into()),
                executable_path: Some(r"C:\Apps\Code.exe".into()),
                window_title: Some("secret-plan.txt - Code".into()),
                title_state: TitleState::Full,
            }),
            Seg::Idle => NewSegment::Idle(IdleReason::Inactivity),
        };
        prev = store
            .apply_update(&SegmentUpdate {
                session_id: session.id,
                heartbeat_at: start,
                extend: prev.map(|p| (p, start)),
                discard: None,
                open: Some((open, start)),
            })
            .unwrap();
        rows.push(match prev.unwrap() {
            OpenSegment::Activity(id) => RowRef::Activity(id),
            OpenSegment::Idle(id) => RowRef::Idle(id),
        });
    }
    let end = t(10 * i64::try_from(segments.len()).unwrap());
    if running {
        store
            .apply_update(&SegmentUpdate {
                session_id: session.id,
                heartbeat_at: end,
                extend: prev.map(|p| (p, end)),
                discard: None,
                open: None,
            })
            .unwrap();
    } else {
        store
            .finish_session(
                session.id,
                end,
                SessionStatus::Stopped,
                prev.map(|p| (p, end)),
            )
            .unwrap();
    }
    Fixture {
        store,
        day: local_day_bounds(at(0, 0).date_naive(), &Utc).unwrap(),
        project,
        rows,
    }
}

fn slice(f: &Fixture, row: usize, from: i64, to: i64) -> Slice {
    Slice {
        source: f.rows[row],
        start: t(from),
        end: t(to),
    }
}

/// Runs `then` with the day review inputs as stored now.
fn with_input<R>(f: &Fixture, then: impl FnOnce(&ReviewInput<'_>) -> R) -> R {
    let data = f.store.day_review_data(&f.day).unwrap();
    let ledger = build_day_ledger(
        f.day,
        &data.records,
        TimeDelta::seconds(10),
        None,
        f.day.end,
    );
    then(&ReviewInput {
        date: f.day.date,
        ledger: &ledger,
        activities: &data.records.activities,
        idle_periods: &data.records.idle_periods,
        contexts: &data.contexts,
        rules: &data.rules,
        evidence: data.evidence.as_deref(),
        allocations: &data.allocations,
    })
}

fn review(f: &Fixture) -> DayReview {
    with_input(f, build_day_review)
}

fn new(f: &Fixture, source: AllocationSource) -> NewAllocation {
    let slices = match &source {
        AllocationSource::Suggestion { slices, .. } | AllocationSource::Manual { slices } => {
            slices.clone()
        }
        AllocationSource::Unobserved(_) => Vec::new(),
    };
    NewAllocation {
        day: f.day,
        time_zone: "UTC".into(),
        utc_offset_minutes: 0,
        project: Some(f.project),
        category: Some(ActivityCategory::Development),
        note: None,
        basis: with_input(f, |input| SliceReader::new(input).basis(&slices)),
        source,
    }
}

fn manual(
    f: &mut Fixture,
    slices: impl FnOnce(&Fixture) -> Vec<Slice>,
) -> Result<AllocationId, AllocationError> {
    let slices = slices(f);
    let request = new(f, AllocationSource::Manual { slices });
    f.store.create_allocation(&request, now())
}

/// Every row of the tracking and evidence tables.
pub(crate) fn tracked_rows(f: &Fixture) -> Vec<Vec<Value>> {
    let mut out = Vec::new();
    for table in [
        "tracking_sessions",
        "activities",
        "idle_periods",
        "evidence_items",
        "evidence_revisions",
        "evidence_state",
        "projects",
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

pub(crate) fn actions(f: &Fixture, id: AllocationId) -> Vec<String> {
    f.store
        .allocation_history(id)
        .unwrap()
        .into_iter()
        .map(|e| e.action)
        .collect()
}

// ----- creating -----------------------------------------------------------------------

#[test]
fn a_draft_round_trips_with_one_audit_event() {
    let mut f = fixture(&[Seg::Work, Seg::Idle, Seg::Work], false);
    let before = tracked_rows(&f);
    let slices = vec![slice(&f, 0, 0, 10), slice(&f, 1, 10, 15)];
    let id = manual(&mut f, |_| slices.clone()).unwrap();
    let stored = f.store.allocation(id).unwrap().unwrap();
    assert_eq!(stored.slices, slices);
    assert_eq!(stored.status, AllocationStatus::Draft);
    assert_eq!(stored.origin, AllocationOrigin::Manual);
    assert_eq!(stored.project, Some(f.project));
    assert_eq!(stored.basis.slices.len(), 2);
    assert_eq!(
        f.store.allocations_touching(&f.day).unwrap(),
        vec![stored.clone()]
    );

    let history = f.store.allocation_history(id).unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].action, "create");
    assert!(history[0].before.is_none());
    assert_eq!(
        history[0].after.as_ref().unwrap()["slices"],
        serde_json::to_value(&stored.slices).unwrap()
    );
    let json = serde_json::to_string(&history).unwrap();
    assert!(!json.contains("secret-plan"), "no window title is stored");
    assert_eq!(tracked_rows(&f), before, "activity rows are only read");
}

#[test]
fn time_is_allocated_at_most_once() {
    let mut f = fixture(&[Seg::Work, Seg::Work], false);
    manual(&mut f, |x| vec![slice(x, 0, 0, 6)]).unwrap();
    assert!(matches!(
        manual(&mut f, |x| vec![slice(x, 0, 5, 10)]),
        Err(AllocationError::Overlap)
    ));
    manual(&mut f, |x| vec![slice(x, 0, 6, 10)]).unwrap();
    // A rejected suggestion does not take its time.
    let rejected = new(
        &f,
        AllocationSource::Suggestion {
            suggestion_id: "a".repeat(64),
            slices: vec![slice(&f, 1, 10, 20)],
            evidence: vec![],
            edited: false,
        },
    );
    f.store.reject_suggestion(&rejected, now()).unwrap();
    manual(&mut f, |x| vec![slice(x, 1, 10, 20)]).unwrap();
}

#[test]
fn slices_must_lie_inside_their_finished_rows_and_the_day() {
    let mut f = fixture(&[Seg::Work, Seg::Work], false);
    assert!(matches!(
        manual(&mut f, |x| vec![slice(x, 0, 5, 15)]),
        Err(AllocationError::OutsideSource)
    ));
    let mut missing = slice(&f, 0, 0, 5);
    missing.source = RowRef::Activity(worklog_core::ActivityId(999));
    assert!(matches!(
        manual(&mut f, |_| vec![missing]),
        Err(AllocationError::SourceMissing)
    ));
    assert!(matches!(
        manual(&mut f, |x| vec![slice(x, 0, 0, 5), slice(x, 0, 4, 8)]),
        Err(AllocationError::Invalid(_))
    ));
    assert!(matches!(
        manual(&mut f, |_| vec![]),
        Err(AllocationError::Invalid(_))
    ));
    let mut other_day = new(
        &f,
        AllocationSource::Manual {
            slices: vec![slice(&f, 0, 0, 5)],
        },
    );
    other_day.day = local_day_bounds(f.day.date.succ_opt().unwrap(), &Utc).unwrap();
    assert!(matches!(
        f.store.create_allocation(&other_day, now()),
        Err(AllocationError::OutsideDay(_))
    ));

    let mut running = fixture(&[Seg::Work], true);
    assert!(matches!(
        manual(&mut running, |x| vec![slice(x, 0, 0, 5)]),
        Err(AllocationError::SessionActive)
    ));
}

#[test]
fn projects_must_exist_and_be_active_and_notes_are_bounded() {
    let mut f = fixture(&[Seg::Work], false);
    let mut request = new(
        &f,
        AllocationSource::Manual {
            slices: vec![slice(&f, 0, 0, 5)],
        },
    );
    request.project = Some(ProjectId(99));
    assert!(matches!(
        f.store.create_allocation(&request, now()),
        Err(AllocationError::ProjectNotFound)
    ));
    f.store
        .set_project_archived(f.project, true, now())
        .unwrap();
    request.project = Some(f.project);
    assert!(matches!(
        f.store.create_allocation(&request, now()),
        Err(AllocationError::ProjectArchived)
    ));
    request.project = None;
    request.note = Some("x".repeat(2001));
    assert!(matches!(
        f.store.create_allocation(&request, now()),
        Err(AllocationError::Invalid(_))
    ));
    request.note = Some("pairing with the team".into());
    let id = f.store.create_allocation(&request, now()).unwrap();
    let stored = f.store.allocation(id).unwrap().unwrap();
    assert_eq!(stored.project, None, "a category-only entry");
}

#[test]
fn unobserved_time_never_overlaps_recorded_or_other_unobserved_time() {
    let mut f = fixture(&[Seg::Work, Seg::Idle], false);
    let range = |from, to| {
        AllocationSource::Unobserved(UnobservedRange {
            start: t(from),
            end: t(to),
        })
    };
    let recorded = new(&f, range(15, 40));
    assert!(matches!(
        f.store.create_allocation(&recorded, now()),
        Err(AllocationError::ObservedTime)
    ));
    let meeting = new(&f, range(60, 90));
    let id = f.store.create_allocation(&meeting, now()).unwrap();
    let stored = f.store.allocation(id).unwrap().unwrap();
    assert_eq!(stored.origin, AllocationOrigin::UnobservedManual);
    assert!(stored.slices.is_empty());
    assert!(matches!(
        f.store.create_allocation(&new(&f, range(80, 100)), now()),
        Err(AllocationError::Overlap)
    ));

    let day = review(&f);
    assert_eq!(day.totals.unobserved_manual_ms, 30 * 60_000);
    assert_eq!(
        day.ledger.observed.activity_ms,
        10 * 60_000,
        "observed is unchanged"
    );
}

// ----- changing -----------------------------------------------------------------------

#[test]
fn approved_entries_are_read_only_until_reopened() {
    let mut f = fixture(&[Seg::Work, Seg::Work], false);
    let suggestion = new(
        &f,
        AllocationSource::Suggestion {
            suggestion_id: "b".repeat(64),
            slices: vec![slice(&f, 0, 0, 10)],
            evidence: vec![],
            edited: false,
        },
    );
    let id = f.store.create_allocation(&suggestion, now()).unwrap();
    let edit = AllocationEdit {
        category: Some(Some(ActivityCategory::ReviewTesting)),
        note: Some(Some("  code review  ".into())),
        ..AllocationEdit::default()
    };
    f.store.edit_allocation(id, &edit, now()).unwrap();
    let edited = f.store.allocation(id).unwrap().unwrap();
    assert_eq!(edited.origin, AllocationOrigin::SuggestionEdited);
    assert_eq!(edited.category, Some(ActivityCategory::ReviewTesting));
    assert_eq!(edited.note.as_deref(), Some("code review"));

    f.store.approve_allocations(&[id], now()).unwrap();
    let approved = f.store.allocation(id).unwrap().unwrap();
    assert_eq!(approved.status, AllocationStatus::Approved);
    assert_eq!(approved.approved_at, Some(now()));
    assert!(matches!(
        f.store.edit_allocation(id, &edit, now()),
        Err(AllocationError::Approved)
    ));
    assert!(matches!(
        f.store.delete_allocation(id, now()),
        Err(AllocationError::Approved)
    ));
    assert!(matches!(
        f.store.approve_allocations(&[id], now()),
        Err(AllocationError::Approved)
    ));

    f.store.reopen_allocation(id, now()).unwrap();
    let reopened = f.store.allocation(id).unwrap().unwrap();
    assert_eq!(reopened.status, AllocationStatus::Draft);
    assert_eq!(reopened.approved_at, None);
    f.store.delete_allocation(id, now()).unwrap();
    assert!(f.store.allocation(id).unwrap().is_none());
    assert_eq!(
        actions(&f, id),
        ["create", "edit", "approve", "reopen", "delete_draft"]
    );
}

#[test]
fn approving_is_all_or_nothing() {
    let mut f = fixture(&[Seg::Work, Seg::Work], false);
    let a = manual(&mut f, |x| vec![slice(x, 0, 0, 10)]).unwrap();
    let b = manual(&mut f, |x| vec![slice(x, 1, 10, 20)]).unwrap();
    // The second row disappears (a test database only).
    let RowRef::Activity(gone) = f.rows[1] else {
        unreachable!()
    };
    f.store
        .conn
        .execute("DELETE FROM activities WHERE id = ?1", [gone.0])
        .unwrap();
    assert!(matches!(
        f.store.approve_allocations(&[a, b], now()),
        Err(AllocationError::SourceMissing)
    ));
    for id in [a, b] {
        assert_eq!(
            f.store.allocation(id).unwrap().unwrap().status,
            AllocationStatus::Draft
        );
        assert_eq!(actions(&f, id), ["create"], "no event of a failed approval");
    }
    // The review shows the orphan; the decision itself is kept.
    let day = review(&f);
    let orphan = day
        .allocations
        .iter()
        .find(|v| v.allocation.id == b)
        .unwrap();
    assert!(orphan.orphaned);
    assert_eq!(
        orphan.changes,
        vec![AllocationChange::SliceMissing {
            slice: slice(&f, 1, 10, 20)
        }]
    );
    f.store.approve_allocations(&[a], now()).unwrap();
}

#[test]
fn splitting_and_merging_keep_the_history_together() {
    let mut f = fixture(&[Seg::Work, Seg::Work, Seg::Work], false);
    let id = manual(&mut f, |x| {
        vec![slice(x, 0, 0, 10), slice(x, 1, 10, 20), slice(x, 2, 20, 30)]
    })
    .unwrap();
    let late = f
        .store
        .split_allocation(id, &Split::At(t(15)), now())
        .unwrap();
    let kept = f.store.allocation(id).unwrap().unwrap();
    let moved = f.store.allocation(late).unwrap().unwrap();
    assert_eq!(kept.slices, vec![slice(&f, 0, 0, 10), slice(&f, 1, 10, 15)]);
    assert_eq!(
        moved.slices,
        vec![slice(&f, 1, 15, 20), slice(&f, 2, 20, 30)]
    );
    assert_eq!(moved.basis.slices.len(), 2);
    assert_eq!(moved.basis.slices[0].reading, kept.basis.slices[1].reading);

    let last = f
        .store
        .split_allocation(late, &Split::Slices(vec![slice(&f, 2, 20, 30)]), now())
        .unwrap();
    assert!(matches!(
        f.store.split_allocation(id, &Split::At(t(0)), now()),
        Err(AllocationError::Invalid(_))
    ));

    f.store.merge_allocations(id, &[late, last], now()).unwrap();
    let merged = f.store.allocation(id).unwrap().unwrap();
    assert_eq!(merged.observed_ms(), 30 * 60_000);
    assert!(f.store.allocation(late).unwrap().is_none());
    assert_eq!(actions(&f, id), ["create", "split", "merge"]);
    assert_eq!(actions(&f, late), ["split", "split", "merge"]);
    let merge = f.store.allocation_history(last).unwrap().pop().unwrap();
    assert_eq!(merge.related_ids, vec![late, last]);
    assert_eq!(f.store.allocations_touching(&f.day).unwrap().len(), 1);
}

#[test]
fn the_audit_log_is_append_only() {
    let mut f = fixture(&[Seg::Work], false);
    manual(&mut f, |x| vec![slice(x, 0, 0, 10)]).unwrap();
    for sql in [
        "UPDATE allocation_events SET action = 'edit'",
        "DELETE FROM allocation_events",
    ] {
        let err = f.store.conn.execute(sql, []).unwrap_err();
        assert!(err.to_string().contains("append-only"), "{err}");
    }
}

// ----- rejecting ----------------------------------------------------------------------

#[test]
fn a_rejected_suggestion_is_marked_and_its_time_stays_free() {
    let mut f = fixture(&[Seg::Work, Seg::Work], false);
    let first = review(&f);
    assert_eq!(first.suggestions.len(), 1);
    let s = &first.suggestions[0];
    let slices: Vec<Slice> = s
        .members
        .iter()
        .map(|m| Slice {
            source: RowRef::Activity(m.activity_id),
            start: m.start,
            end: m.end,
        })
        .collect();
    let request = new(
        &f,
        AllocationSource::Suggestion {
            suggestion_id: s.suggestion_id.clone(),
            slices,
            evidence: s.evidence.clone(),
            edited: false,
        },
    );
    let rejected = f.store.reject_suggestion(&request, now()).unwrap();
    assert_eq!(actions(&f, rejected), ["reject"]);
    let day = review(&f);
    assert!(day.suggestions[0].rejected);
    assert_eq!(day.suggestions[0].suggestion_id, s.suggestion_id);
    assert_eq!(day.totals.allocated_activity_ms, 0);
    assert!(matches!(
        f.store
            .reject_suggestion(&new(&f, AllocationSource::Manual { slices: vec![] }), now()),
        Err(AllocationError::Invalid(_))
    ));

    // Once the time is taken, the rejected one cannot be reopened.
    let taken = manual(&mut f, |x| vec![slice(x, 0, 0, 10)]).unwrap();
    assert!(matches!(
        f.store.reopen_allocation(rejected, now()),
        Err(AllocationError::Overlap)
    ));
    f.store.delete_allocation(taken, now()).unwrap();
    f.store.reopen_allocation(rejected, now()).unwrap();
    let day = review(&f);
    assert_eq!(day.totals.suggested_ms, 0, "the reopened draft covers it");
    assert_eq!(day.totals.allocated_activity_ms, 20 * 60_000);
}

#[test]
fn a_draft_rejected_later_returns_its_time_to_the_suggestions() {
    let mut f = fixture(&[Seg::Work], false);
    let id = manual(&mut f, |x| vec![slice(x, 0, 0, 10)]).unwrap();
    assert_eq!(review(&f).totals.suggested_ms, 0);
    f.store.reject_allocation(id, now()).unwrap();
    let day = review(&f);
    assert_eq!(day.totals.suggested_ms, 10 * 60_000);
    assert!(
        !day.suggestions[0].rejected,
        "a manual entry names no suggestion"
    );
    assert!(matches!(
        f.store.reject_allocation(id, now()),
        Err(AllocationError::NotDraft(_))
    ));
}

// ----- the day review and projects ----------------------------------------------------

#[test]
fn the_review_shows_decisions_and_never_writes() {
    let mut f = fixture(&[Seg::Work, Seg::Idle, Seg::Work], false);
    manual(&mut f, |x| vec![slice(x, 0, 0, 10), slice(x, 1, 10, 13)]).unwrap();
    let before = tracked_rows(&f);
    let events: i64 = f
        .store
        .conn
        .query_row("SELECT count(*) FROM allocation_events", [], |r| r.get(0))
        .unwrap();
    let day = review(&f);
    assert_eq!(day.totals.allocated_activity_ms, 10 * 60_000);
    assert_eq!(day.totals.allocated_idle_ms, 3 * 60_000);
    assert_eq!(
        day.totals.suggested_ms + day.totals.excluded_ms + day.totals.allocated_activity_ms,
        day.ledger.observed.activity_ms
    );
    assert_eq!(
        day.totals.idle_ms + day.totals.allocated_idle_ms,
        day.ledger.observed.idle_ms()
    );
    assert_eq!(day.allocations.len(), 1);
    assert!(day.allocations[0].changes.is_empty());
    assert!(matches!(
        day.suggestions[0].project,
        SuggestedProject::Unresolved
    ));
    assert_eq!(tracked_rows(&f), before);
    let after: i64 = f
        .store
        .conn
        .query_row("SELECT count(*) FROM allocation_events", [], |r| r.get(0))
        .unwrap();
    assert_eq!(after, events);
}

#[test]
fn a_project_with_entries_is_archived_not_deleted() {
    let mut f = fixture(&[Seg::Work], false);
    let id = manual(&mut f, |x| vec![slice(x, 0, 0, 10)]).unwrap();
    f.store.reject_allocation(id, now()).unwrap();
    assert!(matches!(
        f.store.delete_project(f.project),
        Err(ProjectError::HasAllocations(1))
    ));
    // The foreign key refuses it too.
    let err = f
        .store
        .conn
        .execute("DELETE FROM projects WHERE id = ?1", [f.project.0])
        .unwrap_err();
    assert!(err.to_string().contains("FOREIGN KEY"), "{err}");
    f.store
        .set_project_archived(f.project, true, now())
        .unwrap();
    assert!(f.store.allocation(id).unwrap().is_some());

    f.store.delete_allocation(id, now()).unwrap();
    f.store.delete_project(f.project).unwrap();
}
