//! The read behind an export with entries (ADR-0019, Stage 10.2) against real stores:
//! one snapshot while another connection writes, read-only, only the exported dates,
//! and change codes equal to the Day review's.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::time::Instant;

use chrono::{NaiveDate, TimeDelta, Utc};
use worklog_core::{
    ActivityDetails, ActivityStore, DayWindow, IdleReason, NewSegment, SegmentUpdate,
    SessionStatus, TitleState, local_day_bounds,
};
use worklog_correlation::{
    ActivityCategory, AllocationChange, AllocationId, AllocationStatus, RowRef, Slice,
    SuggestedProject, UnobservedRange,
};
use worklog_evidence::{EvidenceKind, RepositoryRef};

use crate::allocation_tests::{Fixture, Seg, fixture, now, t};
use crate::day_decisions::{EntryFields, ReviewDay};
use crate::evidence_tests::{at, clone_with, commit, key, sighting};
use crate::store::SqliteStore;
use crate::{OpenMode, StoreOptions};

fn review_day(day: DayWindow) -> ReviewDay {
    ReviewDay {
        day,
        time_zone: "UTC".into(),
        utc_offset_minutes: 0,
        gap_threshold: TimeDelta::seconds(10),
        live: None,
        now: now(),
    }
}

fn fields(f: &Fixture) -> EntryFields {
    EntryFields {
        project: Some(f.project),
        category: Some(ActivityCategory::Development),
        note: Some("Export contract".into()),
    }
}

fn slice(f: &Fixture, row: usize) -> Slice {
    let from = 10 * i64::try_from(row).unwrap();
    Slice {
        source: f.rows[row],
        start: t(from),
        end: t(from + 10),
    }
}

fn entry(store: &mut SqliteStore, f: &Fixture, row: usize) -> AllocationId {
    store
        .allocate_ranges(&review_day(f.day), &[slice(f, row)], &fields(f))
        .unwrap()
}

fn unobserved(store: &mut SqliteStore, day: DayWindow, f: &Fixture) -> AllocationId {
    let start = day.start + TimeDelta::hours(20);
    store
        .add_unobserved_time(
            &ReviewDay {
                now: day.end,
                ..review_day(day)
            },
            UnobservedRange {
                start,
                end: start + TimeDelta::minutes(30),
            },
            &fields(f),
        )
        .unwrap()
}

fn other_day(f: &Fixture, days: i64) -> DayWindow {
    local_day_bounds(f.day.date + TimeDelta::days(days), &Utc).unwrap()
}

/// A copy of the in-memory store in `dir`, opened by a writer and a read-only reader.
fn on_disk(f: &Fixture, dir: &Path) -> (SqliteStore, SqliteStore) {
    let path = dir.join("worklog.db");
    f.store
        .conn
        .execute("VACUUM INTO ?1", [path.to_str().unwrap()])
        .unwrap();
    let writer =
        SqliteStore::open(&path, OpenMode::ReadWriteMigrate, StoreOptions::default()).unwrap();
    let reader = SqliteStore::open(&path, OpenMode::ReadOnly, StoreOptions::default()).unwrap();
    (writer, reader)
}

fn ids(allocations: &[worklog_correlation::Allocation]) -> Vec<AllocationId> {
    allocations.iter().map(|a| a.id).collect()
}

#[test]
fn the_snapshot_is_the_day_review_with_its_change_codes() {
    let mut f = fixture(&[Seg::Work, Seg::Work, Seg::Idle], false);
    let mut store = std::mem::replace(&mut f.store, SqliteStore::open_in_memory().unwrap());
    let approved = entry(&mut store, &f, 0);
    let draft = entry(&mut store, &f, 1);
    let added = unobserved(&mut store, f.day, &f);
    store
        .approve_allocations(&[approved, added], now())
        .unwrap();
    // Since then: the first row is assigned to another project, the second row is gone.
    let beta = store.create_project("Beta", now()).unwrap();
    let RowRef::Activity(first) = f.rows[0] else {
        unreachable!()
    };
    store.set_activity_project(first, beta, now()).unwrap();
    let RowRef::Activity(gone) = f.rows[1] else {
        unreachable!()
    };
    store
        .conn
        .execute("DELETE FROM activities WHERE id = ?1", [gone.0])
        .unwrap();

    let snapshot = store.entries_snapshot(&[f.day]).unwrap();
    assert_eq!(ids(&snapshot.allocations), [approved, draft, added]);
    let records = store.export_snapshot(f.day.start, f.day.end).unwrap();
    assert_eq!(snapshot.records, records.records);
    assert_eq!(snapshot.policy, records.policy);

    let review = store.review_day(&review_day(f.day)).unwrap();
    for view in &review.allocations {
        assert_eq!(
            snapshot.changes[&view.allocation.id], view.changes,
            "entry {:?}",
            view.allocation.id
        );
    }
    assert_eq!(snapshot.changes.len(), 3);
    assert!(
        snapshot.changes[&approved]
            .iter()
            .any(|c| matches!(c, AllocationChange::ProjectChanged { .. }))
    );
    assert!(
        snapshot.changes[&draft]
            .iter()
            .any(|c| matches!(c, AllocationChange::SliceMissing { .. }))
    );
    assert!(snapshot.changes[&added].is_empty());

    // Every project is returned, archived ones too; the exporter writes only used ones.
    store.set_project_archived(beta, true, now()).unwrap();
    let projects = store.entries_snapshot(&[f.day]).unwrap().projects;
    let names: Vec<_> = projects
        .iter()
        .map(|p| (p.name.as_str(), p.archived))
        .collect();
    assert_eq!(names, [("Alpha", false), ("Beta", true)]);
    assert!(projects.iter().any(|p| p.id == f.project));
}

#[test]
fn only_allocations_of_the_exported_dates_are_read() {
    let mut f = fixture(&[Seg::Work], false);
    let mut store = std::mem::replace(&mut f.store, SqliteStore::open_in_memory().unwrap());
    let (before, after) = (other_day(&f, -1), other_day(&f, 1));
    let a = unobserved(&mut store, before, &f);
    let b = entry(&mut store, &f, 0);
    let c = unobserved(&mut store, after, &f);
    store.reject_allocation(c, now()).unwrap();

    let one = store.entries_snapshot(&[f.day]).unwrap();
    assert_eq!(ids(&one.allocations), [b]);
    assert_eq!(one.changes.keys().copied().collect::<Vec<_>>(), [b]);
    let three = store.entries_snapshot(&[before, f.day, after]).unwrap();
    assert_eq!(ids(&three.allocations), [a, b, c], "any status, by date");
    assert_eq!(
        three
            .allocations
            .iter()
            .map(|x| x.status)
            .collect::<Vec<_>>(),
        [
            AllocationStatus::Draft,
            AllocationStatus::Draft,
            AllocationStatus::Rejected
        ]
    );
    assert_eq!(
        three.records,
        store
            .export_snapshot(before.start, after.end)
            .unwrap()
            .records
    );
    let two = store.entries_snapshot(&[after, other_day(&f, 2)]).unwrap();
    assert_eq!(ids(&two.allocations), [c]);
    assert!(two.records.sessions.is_empty());

    let none = store.entries_snapshot(&[]).unwrap();
    assert!(none.allocations.is_empty() && none.records.sessions.is_empty());
}

#[test]
fn the_snapshot_holds_while_another_connection_writes() {
    let mut f = fixture(&[Seg::Work, Seg::Work], false);
    let mut store = std::mem::replace(&mut f.store, SqliteStore::open_in_memory().unwrap());
    let first = entry(&mut store, &f, 0);
    store.approve_allocations(&[first], now()).unwrap();
    f.store = store;
    let dir = tempfile::tempdir().unwrap();
    let (mut writer, reader) = on_disk(&f, dir.path());

    let mut written = None;
    let snapshot = reader
        .entries_snapshot_with(&[f.day], || {
            // The writer is never blocked by the open read (WAL).
            let second = entry(&mut writer, &f, 1);
            writer.approve_allocations(&[second], now()).unwrap();
            writer.create_project("Gamma", now()).unwrap();
            written = Some(second);
        })
        .unwrap();
    let second = written.unwrap();
    assert_eq!(ids(&snapshot.allocations), [first], "read before the write");
    assert_eq!(snapshot.changes.len(), 1);
    assert_eq!(snapshot.projects.len(), 1);

    let later = reader.entries_snapshot(&[f.day]).unwrap();
    assert_eq!(ids(&later.allocations), [first, second]);
    assert_eq!(later.projects.len(), 2);
}

#[test]
fn a_read_only_snapshot_writes_nothing_and_cannot() {
    let mut f = fixture(&[Seg::Work, Seg::Work], false);
    let mut store = std::mem::replace(&mut f.store, SqliteStore::open_in_memory().unwrap());
    let draft = entry(&mut store, &f, 0);
    f.store = store;
    let dir = tempfile::tempdir().unwrap();
    let (writer, mut reader) = on_disk(&f, dir.path());
    drop(writer);

    let count = |s: &SqliteStore, table: &str| -> i64 {
        s.conn
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
            .unwrap()
    };
    let before: Vec<i64> = ["allocations", "allocation_events", "projects"]
        .iter()
        .map(|table| count(&reader, table))
        .collect();
    let snapshot = reader.entries_snapshot(&[f.day]).unwrap();
    assert_eq!(ids(&snapshot.allocations), [draft]);
    let after: Vec<i64> = ["allocations", "allocation_events", "projects"]
        .iter()
        .map(|table| count(&reader, table))
        .collect();
    assert_eq!(before, after);

    assert!(reader.approve_allocations(&[draft], now()).is_err());
    assert!(
        reader
            .conn
            .execute("DELETE FROM allocations WHERE id = ?1", [draft.0])
            .is_err()
    );
    assert_eq!(count(&reader, "allocations"), 1);
}

// ----- linked evidence ------------------------------------------------------------------

const WORKLOG: &str = "https://github.com/acme/worklog-assistant";

#[test]
fn linked_events_have_their_kind() {
    let mut f = crate::evidence_tests::fixture();
    let clone = clone_with(r"C:\src\worklog-assistant", &[("origin", WORKLOG)]);
    f.store.upsert_local_clone(&clone, at(8, 0)).unwrap();
    let alpha = f.store.create_project("Alpha", at(8, 0)).unwrap();
    f.store
        .link_project_repository(alpha, &RepositoryRef::Remote(key(WORKLOG)), at(8, 0))
        .unwrap();
    // Two editor windows of the repository from 09:00, five minutes each.
    let session = f.store.start_session(at(9, 0)).unwrap();
    let mut prev = None;
    let mut time = at(9, 0);
    for _ in 0..2 {
        let details = ActivityDetails {
            pid: Some(7),
            process_name: Some("Code.exe".into()),
            executable_path: Some(r"C:\Apps\Code.exe".into()),
            window_title: Some("review.rs - worklog-assistant - Visual Studio Code".into()),
            title_state: TitleState::Full,
        };
        prev = f
            .store
            .apply_update(&SegmentUpdate {
                session_id: session.id,
                heartbeat_at: time,
                extend: prev.map(|p| (p, time)),
                discard: None,
                open: Some((NewSegment::Activity(details), time)),
            })
            .unwrap();
        time += TimeDelta::minutes(5);
    }
    f.store
        .finish_session(
            session.id,
            time,
            SessionStatus::Stopped,
            prev.map(|p| (p, time)),
        )
        .unwrap();
    f.store
        .record_commit(f.git, f.git_run, &commit('a', 7), &sighting('a', &clone))
        .unwrap();

    let day = local_day_bounds(at(0, 0).date_naive(), &Utc).unwrap();
    let rd = review_day(day);
    let review = f.store.review_day(&rd).unwrap();
    let suggestion = review
        .suggestions
        .iter()
        .find(|s| s.project == SuggestedProject::Resolved { project: alpha })
        .unwrap();
    let id = f
        .store
        .accept_suggestion(&rd, &suggestion.suggestion_id, None)
        .unwrap();
    f.store.approve_allocations(&[id], now()).unwrap();

    let snapshot = f.store.entries_snapshot(&[day]).unwrap();
    let allocation = &snapshot.allocations[0];
    assert_eq!(allocation.evidence.len(), 1);
    assert_eq!(
        snapshot.evidence_kinds,
        HashMap::from([(allocation.evidence[0].clone(), EvidenceKind::Commit)])
    );
    assert!(snapshot.changes[&id].is_empty());

    // Without your evidence markers (unreadable, or a link outside the window), the
    // stored item still names the kind.
    let kinds = crate::export_entries::linked_kinds(&f.store.conn, &snapshot.allocations, None);
    assert_eq!(kinds, snapshot.evidence_kinds);
}

// ----- timing ---------------------------------------------------------------------------

/// Rows per day and entries per day of the timing fixture.
const ROWS_PER_DAY: usize = 5_000;
const ENTRIES_PER_DAY: usize = 10;

/// Times `entries_snapshot` over 31 days of `ROWS_PER_DAY` rows and `ENTRIES_PER_DAY`
/// approved entries each. Run with
/// `cargo test -p worklog-storage --release -- --ignored --nocapture entries_snapshot_timing`.
#[test]
#[ignore = "timing; run in a release build"]
fn entries_snapshot_timing_for_31_days() {
    let mut store = SqliteStore::open_in_memory().unwrap();
    let project = store.create_project("Alpha", at(8, 0)).unwrap();
    let first = NaiveDate::from_ymd_opt(2027, 1, 1).unwrap();
    let mut days = Vec::new();
    for d in 0..31 {
        let day = local_day_bounds(first + TimeDelta::days(d), &Utc).unwrap();
        days.push(day);
        let start = day.start + TimeDelta::hours(6);
        let session = store.start_session(start).unwrap();
        let mut prev = None;
        let mut rows = Vec::new();
        let mut time = start;
        for i in 0..ROWS_PER_DAY {
            let open = if i % 10 == 9 {
                NewSegment::Idle(IdleReason::Inactivity)
            } else {
                NewSegment::Activity(ActivityDetails {
                    pid: Some(7),
                    process_name: Some(format!("App{}.exe", i % 7)),
                    executable_path: Some(format!(r"C:\Apps\App{}.exe", i % 7)),
                    window_title: Some(format!("document {i} - editor")),
                    title_state: TitleState::Full,
                })
            };
            prev = store
                .apply_update(&SegmentUpdate {
                    session_id: session.id,
                    heartbeat_at: time,
                    extend: prev.map(|p| (p, time)),
                    discard: None,
                    open: Some((open, time)),
                })
                .unwrap();
            rows.push((prev.unwrap(), time));
            time += TimeDelta::seconds(10);
        }
        store
            .finish_session(
                session.id,
                time,
                SessionStatus::Stopped,
                prev.map(|p| (p, time)),
            )
            .unwrap();
        let rd = ReviewDay {
            now: day.end,
            ..review_day(day)
        };
        let fields = EntryFields {
            project: Some(project),
            category: Some(ActivityCategory::Development),
            note: None,
        };
        let step = ROWS_PER_DAY / ENTRIES_PER_DAY;
        let mut ids = Vec::new();
        for e in 0..ENTRIES_PER_DAY {
            let slices: Vec<Slice> = rows[e * step..e * step + 5]
                .iter()
                .map(|&(segment, from)| Slice {
                    source: match segment {
                        worklog_core::OpenSegment::Activity(id) => RowRef::Activity(id),
                        worklog_core::OpenSegment::Idle(id) => RowRef::Idle(id),
                    },
                    start: from,
                    end: from + TimeDelta::seconds(10),
                })
                .collect();
            ids.push(store.allocate_ranges(&rd, &slices, &fields).unwrap());
        }
        store.approve_allocations(&ids, day.end).unwrap();
    }

    let mut times = Vec::new();
    let mut snapshot = None;
    for _ in 0..5 {
        let started = Instant::now();
        snapshot = Some(store.entries_snapshot(&days).unwrap());
        times.push(started.elapsed());
    }
    let snapshot = snapshot.unwrap();
    assert_eq!(snapshot.allocations.len(), 31 * ENTRIES_PER_DAY);
    assert_eq!(
        snapshot.records.activities.len() + snapshot.records.idle_periods.len(),
        31 * ROWS_PER_DAY
    );
    let dates: BTreeSet<_> = snapshot.allocations.iter().map(|a| a.local_date).collect();
    assert_eq!(dates.len(), 31);
    times.sort();
    println!(
        "entries_snapshot, 31 days x {ROWS_PER_DAY} rows x {ENTRIES_PER_DAY} entries: \
         min {:?}, median {:?}, max {:?}",
        times[0], times[2], times[4]
    );
}
