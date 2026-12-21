//! Worklogs sent to Jira: saved before they are sent, an entry in at most one live worklog,
//! and what each state allows (ADR-0022, "Never posting twice").

use std::collections::HashSet;
use std::path::Path;
use std::sync::Barrier;

use chrono::{DateTime, TimeDelta, TimeZone, Utc};
use worklog_core::{StoreError, local_day_bounds};
use worklog_correlation::{ActivityCategory, AllocationId, UnobservedRange};
use worklog_credentials::{MemoryCredentialStore, Secret};

use crate::connection::{OpenMode, StoreOptions};
use crate::day_decisions::{EntryFields, ReviewDay};
use crate::jira::{JiraAuthKind, JiraConnectionId, JiraToken, NewJiraConnection};
use crate::jira_worklogs::{
    JiraWorklogEntry, JiraWorklogError, JiraWorklogId, JiraWorklogOutcome, JiraWorklogState,
    NewJiraWorklog, SavedJiraWorklog,
};
use crate::store::SqliteStore;

const SITE: &str = "demo.atlassian.net";

fn at(hour: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 7, hour, 0, 0).unwrap()
}

fn connect(store: &mut SqliteStore, credentials: &mut MemoryCredentialStore) -> JiraConnectionId {
    let secret = Secret::new("token".to_owned()).unwrap();
    store
        .add_jira_connection(
            credentials,
            &NewJiraConnection {
                site: SITE,
                email: "me@corp.example",
                jql: "project = DEMO",
                token: JiraToken {
                    secret: &secret,
                    auth_kind: JiraAuthKind::Classic,
                    cloud_id: None,
                    account_id: "a",
                    account_name: "Mia",
                },
            },
            at(1),
        )
        .unwrap()
}

/// An approved hour from `hour`:00.
fn approved(store: &mut SqliteStore, hour: u32) -> JiraWorklogEntry {
    let id = store
        .add_unobserved_time(
            &ReviewDay {
                day: local_day_bounds(at(0).date_naive(), &Utc).unwrap(),
                time_zone: "Etc/UTC".into(),
                utc_offset_minutes: 0,
                gap_threshold: TimeDelta::minutes(5),
                live: None,
                now: at(20),
            },
            UnobservedRange {
                start: at(hour),
                end: at(hour + 1),
            },
            &EntryFields {
                project: None,
                category: Some(ActivityCategory::PlanningCoordination),
                note: Some("Call".into()),
            },
        )
        .unwrap();
    store.approve_allocations(&[id], at(20)).unwrap();
    JiraWorklogEntry {
        id,
        approved_at: at(20),
    }
}

struct Fixture {
    store: SqliteStore,
    credentials: MemoryCredentialStore,
    connection: JiraConnectionId,
    entries: Vec<JiraWorklogEntry>,
}

fn fixture_in(mut store: SqliteStore) -> Fixture {
    let mut credentials = MemoryCredentialStore::new();
    let connection = connect(&mut store, &mut credentials);
    let entries = vec![approved(&mut store, 9), approved(&mut store, 11)];
    Fixture {
        store,
        credentials,
        connection,
        entries,
    }
}

fn fixture() -> Fixture {
    fixture_in(SqliteStore::open_in_memory().unwrap())
}

fn new<'a>(
    connection: JiraConnectionId,
    issue_key: &'a str,
    entries: &'a [JiraWorklogEntry],
) -> NewJiraWorklog<'a> {
    NewJiraWorklog {
        connection,
        site: SITE,
        issue_key,
        local_date: at(0).date_naive(),
        started: "2026-12-07T09:00:00.000+0000",
        seconds: 3600,
        comment: "Call",
        entries,
    }
}

impl Fixture {
    fn save(
        &mut self,
        issue_key: &str,
        entries: &[JiraWorklogEntry],
    ) -> Result<SavedJiraWorklog, JiraWorklogError> {
        let new = new(self.connection, issue_key, entries);
        self.store.save_jira_worklog(&new, at(21))
    }

    fn settle(
        &mut self,
        id: JiraWorklogId,
        outcome: JiraWorklogOutcome<'_>,
    ) -> Result<(), JiraWorklogError> {
        self.store.settle_jira_worklog(id, outcome, None, at(22))
    }

    fn state(&self, id: JiraWorklogId) -> JiraWorklogState {
        self.store.jira_worklog(id).unwrap().unwrap().state
    }

    fn count(&self) -> i64 {
        let sql = "SELECT count(*) FROM jira_worklogs";
        self.store
            .conn
            .query_row(sql, [], |row| row.get(0))
            .unwrap()
    }
}

fn open(path: &Path) -> SqliteStore {
    SqliteStore::open(path, OpenMode::ReadWriteMigrate, StoreOptions::default()).unwrap()
}

#[test]
fn a_worklog_is_saved_as_pending_with_a_random_post_id() {
    let mut f = fixture();
    let entries = f.entries.clone();
    let first = f.save("DEMO-12", &entries[..1]).unwrap();
    let second = f.save("DEMO-13", &entries[1..]).unwrap();
    let ids: HashSet<&str> = [&*first.post_id, &*second.post_id].into();
    assert_eq!(ids.len(), 2);
    for id in ids {
        assert_eq!(id.len(), 32);
        assert!(id.bytes().all(|b| b.is_ascii_hexdigit()));
    }
    let stored = f.store.jira_worklog(first.id).unwrap().unwrap();
    assert_eq!(stored.state, JiraWorklogState::Pending);
    assert_eq!((&*stored.site, &*stored.issue_key), (SITE, "DEMO-12"));
    assert_eq!(stored.post_id, first.post_id);
    let debug = format!("{stored:?} {:?}", new(f.connection, "DEMO-12", &entries));
    assert!(!debug.contains("DEMO-12") && !debug.contains("Call"));
}

#[test]
fn an_entry_is_in_at_most_one_live_worklog() {
    let mut f = fixture();
    let entries = f.entries.clone();
    let saved = f.save("DEMO-12", &entries[..1]).unwrap();
    let refused = |f: &mut Fixture| {
        // Together with a free entry: that one is not saved either.
        match f.save("DEMO-13", &[entries[1], entries[0]]) {
            Err(JiraWorklogError::AlreadyLogged { issue_key }) => assert_eq!(issue_key, "DEMO-12"),
            other => panic!("{other:?}"),
        }
        assert_eq!(f.count(), 1);
    };
    refused(&mut f);
    f.settle(saved.id, JiraWorklogOutcome::Unknown).unwrap();
    refused(&mut f);
    f.settle(saved.id, JiraWorklogOutcome::Posted { worklog_id: "10" })
        .unwrap();
    refused(&mut f);
    // Reopening and approving again does not free it.
    f.store.reopen_allocation(entries[0].id, at(21)).unwrap();
    refused(&mut f);
    f.store
        .approve_allocations(&[entries[0].id], at(22))
        .unwrap();
    refused(&mut f);
}

#[test]
fn a_failed_worklog_frees_its_entries() {
    let mut f = fixture();
    let entries = f.entries.clone();
    let first = f.save("DEMO-12", &entries).unwrap();
    f.settle(first.id, JiraWorklogOutcome::Failed).unwrap();
    assert!(
        f.store
            .jira_entry_marks(&[entries[0].id])
            .unwrap()
            .is_empty()
    );
    let second = f.save("DEMO-12", &entries).unwrap();
    assert_ne!(first.post_id, second.post_id);
    assert_eq!(f.count(), 2, "the failed one stays as history");
}

#[test]
fn a_settled_worklog_never_changes_again() {
    let mut f = fixture();
    let entries = f.entries.clone();
    let posted = f.save("DEMO-12", &entries[..1]).unwrap().id;
    let failed = f.save("DEMO-13", &entries[1..]).unwrap().id;
    f.settle(posted, JiraWorklogOutcome::Posted { worklog_id: "10" })
        .unwrap();
    f.settle(failed, JiraWorklogOutcome::Failed).unwrap();
    for id in [posted, failed, JiraWorklogId(99)] {
        for outcome in [
            JiraWorklogOutcome::Failed,
            JiraWorklogOutcome::Unknown,
            JiraWorklogOutcome::Posted { worklog_id: "11" },
        ] {
            assert!(matches!(
                f.settle(id, outcome),
                Err(JiraWorklogError::AlreadySettled)
            ));
        }
    }
    assert_eq!(f.state(posted), JiraWorklogState::Posted);
    assert_eq!(f.state(failed), JiraWorklogState::Failed);
}

#[test]
fn entries_that_changed_since_the_draft_are_refused() {
    let mut f = fixture();
    let entry = f.entries[0];
    let changed = |f: &mut Fixture| {
        let result = f.save("DEMO-12", &[entry]);
        assert!(matches!(result, Err(JiraWorklogError::EntryChanged)));
    };
    f.store.reopen_allocation(entry.id, at(21)).unwrap();
    changed(&mut f);
    f.store.approve_allocations(&[entry.id], at(22)).unwrap();
    changed(&mut f);
    f.store.reopen_allocation(entry.id, at(23)).unwrap();
    f.store.delete_allocation(entry.id, at(23)).unwrap();
    changed(&mut f);

    // Of another day than the row.
    let entries = [f.entries[1]];
    let mut other_day = new(f.connection, "DEMO-12", &entries);
    other_day.local_date = at(0).date_naive().succ_opt().unwrap();
    assert!(matches!(
        f.store.save_jira_worklog(&other_day, at(21)),
        Err(JiraWorklogError::EntryChanged)
    ));
    assert!(matches!(
        f.save("DEMO-12", &[]),
        Err(JiraWorklogError::Store(StoreError::InvalidData(_)))
    ));
    assert_eq!(f.count(), 0);
}

#[test]
fn worklogs_outlive_the_connection_and_need_one_to_be_saved() {
    let mut f = fixture();
    let entries = f.entries.clone();
    let saved = f.save("DEMO-12", &entries[..1]).unwrap();
    f.settle(saved.id, JiraWorklogOutcome::Posted { worklog_id: "10" })
        .unwrap();
    // The id may belong to a later connection, so its site is checked as well.
    let elsewhere = NewJiraWorklog {
        site: "other.atlassian.net",
        ..new(f.connection, "DEMO-12", &entries[1..])
    };
    assert!(matches!(
        f.store.save_jira_worklog(&elsewhere, at(20)),
        Err(JiraWorklogError::ConnectionChanged)
    ));
    f.store
        .remove_jira_connection(&mut f.credentials, f.connection)
        .unwrap();
    assert!(matches!(
        f.save("DEMO-12", &entries[1..]),
        Err(JiraWorklogError::ConnectionChanged)
    ));
    let mark = &f.store.jira_entry_marks(&[entries[0].id]).unwrap()[0];
    assert_eq!(mark.state, JiraWorklogState::Posted);
}

/// The app closes or crashes between saving and the answer.
#[test]
fn after_a_crash_a_pending_worklog_is_unknown_and_still_locked() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("w.db");
    let mut f = fixture_in(open(&path));
    let entries = f.entries.clone();
    let sent = f.save("DEMO-12", &entries[..1]).unwrap();
    let posted = f.save("DEMO-13", &entries[1..]).unwrap();
    f.settle(posted.id, JiraWorklogOutcome::Posted { worklog_id: "10" })
        .unwrap();
    drop(f.store);

    f.store = open(&path);
    assert_eq!(f.store.mark_interrupted_jira_worklogs(at(23)).unwrap(), 1);
    assert_eq!(f.store.mark_interrupted_jira_worklogs(at(23)).unwrap(), 0);
    assert_eq!(f.state(sent.id), JiraWorklogState::Unknown);
    assert_eq!(f.state(posted.id), JiraWorklogState::Posted);
    assert!(matches!(
        f.save("DEMO-12", &entries[..1]),
        Err(JiraWorklogError::AlreadyLogged { .. })
    ));
    // The post id is still there to look for.
    let stored = f.store.jira_worklog(sent.id).unwrap().unwrap();
    assert_eq!(stored.post_id, sent.post_id);
    assert_eq!(stored.updated_at, at(23));
}

#[test]
fn of_many_at_once_one_saves_the_worklog() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("w.db");
    let f = fixture_in(open(&path));
    let barrier = Barrier::new(4);
    let saved = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..4)
            .map(|_| {
                scope.spawn(|| {
                    let mut store = open(&path);
                    barrier.wait();
                    match store.save_jira_worklog(&new(f.connection, "DEMO-12", &f.entries), at(21))
                    {
                        Ok(_) => 1,
                        Err(JiraWorklogError::AlreadyLogged { .. }) => 0,
                        Err(other) => panic!("{other}"),
                    }
                })
            })
            .collect();
        threads
            .into_iter()
            .map(|t| t.join().unwrap())
            .sum::<usize>()
    });
    assert_eq!(saved, 1);
    assert_eq!(f.count(), 1);
}

#[test]
fn marks_say_where_an_entry_is_logged_and_whether_it_changed_since() {
    let mut f = fixture();
    let entries = f.entries.clone();
    let ids: Vec<AllocationId> = entries.iter().map(|e| e.id).collect();
    assert!(f.store.jira_entry_marks(&ids).unwrap().is_empty());
    let saved = f.save("DEMO-12", &entries[..1]).unwrap();
    f.settle(saved.id, JiraWorklogOutcome::Posted { worklog_id: "10" })
        .unwrap();
    let marks = f.store.jira_entry_marks(&ids).unwrap();
    assert_eq!(marks.len(), 1);
    let mark = &marks[0];
    assert_eq!((mark.entry, mark.worklog), (ids[0], saved.id));
    assert_eq!((&*mark.issue_key, mark.changed), ("DEMO-12", false));
    f.store.reopen_allocation(ids[0], at(22)).unwrap();
    assert!(f.store.jira_entry_marks(&ids).unwrap()[0].changed);
    f.store.approve_allocations(&[ids[0]], at(23)).unwrap();
    assert!(f.store.jira_entry_marks(&ids).unwrap()[0].changed);
}

/// A posted worklog of both entries whose removal has started.
fn removing(f: &mut Fixture) -> JiraWorklogId {
    let entries = f.entries.clone();
    let id = f.save("DEMO-12", &entries).unwrap().id;
    f.settle(id, JiraWorklogOutcome::Posted { worklog_id: "10" })
        .unwrap();
    f.store.start_removing_jira_worklog(id, at(23)).unwrap();
    id
}

#[test]
fn a_removed_worklog_frees_its_entries_and_stays_as_history() {
    let mut f = fixture();
    let id = removing(&mut f);
    f.settle(id, JiraWorklogOutcome::Removed).unwrap();
    let stored = f.store.jira_worklog(id).unwrap().unwrap();
    assert_eq!(stored.state, JiraWorklogState::Removed);
    assert_eq!(stored.worklog_id.as_deref(), Some("10"));
    let entries = f.entries.clone();
    let ids: Vec<AllocationId> = entries.iter().map(|e| e.id).collect();
    assert!(f.store.jira_entry_marks(&ids).unwrap().is_empty());
    let again = f.save("DEMO-13", &entries).unwrap();
    assert_ne!(again.id, id);
    assert_eq!(f.count(), 2);
    // It never comes back.
    assert!(matches!(
        f.settle(id, JiraWorklogOutcome::Posted { worklog_id: "10" }),
        Err(JiraWorklogError::AlreadySettled)
    ));
}

#[test]
fn a_started_removal_keeps_the_entries_locked_and_jiras_id() {
    let mut f = fixture();
    let id = removing(&mut f);
    let entries = f.entries.clone();
    for _ in 0..2 {
        let stored = f.store.jira_worklog(id).unwrap().unwrap();
        assert_eq!(stored.state, JiraWorklogState::Unknown);
        assert_eq!(stored.worklog_id.as_deref(), Some("10"));
        let mark = &f.store.jira_entry_marks(&[entries[1].id]).unwrap()[0];
        assert!(mark.removing);
        assert!(matches!(
            f.save("DEMO-13", &entries[..1]),
            Err(JiraWorklogError::AlreadyLogged { .. })
        ));
        // Without a clear answer nothing changes.
        f.settle(id, JiraWorklogOutcome::Unknown).unwrap();
    }
    // It was in Jira, so it cannot have failed to get there.
    assert!(matches!(
        f.settle(id, JiraWorklogOutcome::Failed),
        Err(JiraWorklogError::AlreadySettled)
    ));
    f.settle(id, JiraWorklogOutcome::Posted { worklog_id: "10" })
        .unwrap();
    assert!(!f.store.jira_entry_marks(&[entries[1].id]).unwrap()[0].removing);
}

#[test]
fn only_a_posted_worklog_can_be_removed() {
    let mut f = fixture();
    let entries = f.entries.clone();
    let id = f.save("DEMO-12", &entries[..1]).unwrap().id;
    let refused = |f: &mut Fixture, id| {
        assert!(matches!(
            f.store.start_removing_jira_worklog(id, at(23)),
            Err(JiraWorklogError::NotPosted)
        ));
    };
    refused(&mut f, JiraWorklogId(99));
    refused(&mut f, id);
    f.settle(id, JiraWorklogOutcome::Unknown).unwrap();
    refused(&mut f, id);
    // Nor can one end as removed that was perhaps never there.
    assert!(matches!(
        f.settle(id, JiraWorklogOutcome::Removed),
        Err(JiraWorklogError::AlreadySettled)
    ));
    f.settle(id, JiraWorklogOutcome::Failed).unwrap();
    refused(&mut f, id);

    let id = f.save("DEMO-12", &entries[..1]).unwrap().id;
    f.settle(id, JiraWorklogOutcome::Posted { worklog_id: "10" })
        .unwrap();
    f.store.start_removing_jira_worklog(id, at(23)).unwrap();
    refused(&mut f, id);
    f.settle(id, JiraWorklogOutcome::Removed).unwrap();
    refused(&mut f, id);
}

#[test]
fn marks_say_what_a_removal_would_delete() {
    let mut f = fixture();
    let entries = f.entries.clone();
    let id = f.save("DEMO-12", &entries).unwrap().id;
    f.settle(id, JiraWorklogOutcome::Posted { worklog_id: "10" })
        .unwrap();
    f.store.reopen_allocation(entries[1].id, at(22)).unwrap();
    f.store.delete_allocation(entries[1].id, at(22)).unwrap();
    let mark = &f.store.jira_entry_marks(&[entries[0].id]).unwrap()[0];
    assert_eq!((&*mark.site, mark.seconds), (SITE, 3600));
    assert_eq!(mark.local_date, at(0).date_naive());
    assert_eq!(mark.entry_count, 2, "also the one deleted since");
    assert!(!mark.removing);
}
