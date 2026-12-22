//! Tests of `posting` against a Jira in memory and a real database file.

use std::collections::VecDeque;
use std::io::Write;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::process::Command;
use std::sync::Mutex;
use std::time::Duration;

use chrono::Local;
use serde_json::{Value, json};
use worklog_correlation::{ActivityCategory, UnobservedRange};
use worklog_credentials::{MemoryCredentialStore, Secret};
use worklog_drafting::DevelopmentTitles;
use worklog_exporter::{DateRange, ExportOptions};
use worklog_http::{Auth, HttpClient, HttpError, HttpResponse, WriteClient};
use worklog_jira::Waiter;
use worklog_storage::{
    ClaudeSettings, EntryFields, JiraAuthKind, JiraToken, NewJiraConnection, OpenMode, ReviewDay,
    SqliteStore, StoreOptions,
};

use super::*;
use crate::drafting::{PreparedView, prepare, read_entries};

const SEED: &str = "seeded-private-text";
const TOKEN: &str = "ATATT_PostingTokenMustNeverAppear";
const EMAIL: &str = "me@corp.example";
const DAY: &str = "2026-12-07";

/// What Jira does with the next request to add or remove a worklog.
#[derive(Debug, Clone, Copy)]
enum Answer {
    Do,
    /// Does it, but the answer gets lost.
    DoAndTimeOut,
    /// The request gets lost.
    TimeOut,
    Refuse(u16),
    /// The app dies while it waits.
    Crash,
}

/// Holds the worklogs it was given. Each request takes the database's write lock to prove
/// nobody holds it.
#[derive(Debug)]
struct FakeJira {
    db: PathBuf,
    worklogs: Mutex<Vec<(String, Value)>>,
    /// Then `Do`.
    answers: Mutex<VecDeque<Answer>>,
    /// Path and body of each POST.
    posts: Mutex<Vec<(String, Value)>>,
    /// Path of each DELETE.
    removals: Mutex<Vec<String>>,
    /// Answers 404 to lists of worklogs.
    hides_tickets: bool,
}

impl FakeJira {
    fn database_is_free(&self) {
        let options = StoreOptions {
            busy_timeout: Duration::ZERO,
            max_busy_retries: 0,
            retry_backoff: Duration::ZERO,
        };
        SqliteStore::open(&self.db, OpenMode::ReadWriteMigrate, options)
            .unwrap()
            .set_claude_settings(&ClaudeSettings::default())
            .unwrap();
    }

    /// Removes a worklog; `false` when it is not there.
    fn take(&self, ticket: &str, id: &str) -> bool {
        let mut worklogs = self.worklogs.lock().unwrap();
        let before = worklogs.len();
        worklogs.retain(|(of, worklog)| of != ticket || worklog["id"] != id);
        worklogs.len() < before
    }

    fn add(&self, ticket: &str, body: &Value) -> String {
        let mut worklogs = self.worklogs.lock().unwrap();
        // Never one that was used before.
        let id = (10_000 + self.posts.lock().unwrap().len() * 100 + worklogs.len()).to_string();
        worklogs.push((
            ticket.to_owned(),
            json!({
                "id": id, "author": { "accountId": "a" }, "started": body["started"],
                "timeSpentSeconds": body["timeSpentSeconds"], "comment": body["comment"],
                "properties": body["properties"],
            }),
        ));
        id
    }
}

fn answer(status: u16, body: &Value) -> Result<HttpResponse, HttpError> {
    Ok(HttpResponse::new(status, Vec::new(), body.to_string()))
}

fn path_of(url: &str) -> String {
    url.rsplit("/rest/api/3/").next().unwrap().to_owned()
}

impl HttpClient for FakeJira {
    fn get(
        &self,
        url: &str,
        _: &[(&str, &str)],
        _: Option<Auth<'_>>,
    ) -> Result<HttpResponse, HttpError> {
        self.database_is_free();
        let path = path_of(url);
        let path = path.split('?').next().unwrap();
        if path == "myself" {
            return answer(200, &json!({ "accountId": "a", "displayName": "Mia" }));
        }
        if path == "search/jql" {
            let issues: Vec<Value> = (12..=16)
                .map(|n| {
                    json!({ "key": format!("DEMO-{n}"), "fields": { "summary": SEED,
                        "issuetype": { "name": "Bug" }, "status": { "name": "To Do" } } })
                })
                .collect();
            return answer(200, &json!({ "isLast": true, "issues": issues }));
        }
        let ticket = path
            .strip_prefix("issue/")
            .and_then(|rest| rest.strip_suffix("/worklog"))
            .unwrap();
        if self.hides_tickets {
            return answer(404, &json!({ "errorMessages": [SEED] }));
        }
        let worklogs: Vec<Value> = self
            .worklogs
            .lock()
            .unwrap()
            .iter()
            .filter(|(of, _)| of == ticket)
            .map(|(_, worklog)| worklog.clone())
            .collect();
        answer(
            200,
            &json!({ "total": worklogs.len(), "worklogs": worklogs }),
        )
    }
}

impl WriteClient for FakeJira {
    fn post_json(
        &self,
        url: &str,
        _: &[(&str, &str)],
        _: Auth<'_>,
        body: &str,
    ) -> Result<HttpResponse, HttpError> {
        self.database_is_free();
        let path = path_of(url);
        let body: Value = serde_json::from_str(body).unwrap();
        let ticket = path
            .strip_prefix("issue/")
            .and_then(|rest| rest.strip_suffix("/worklog?notifyUsers=false"))
            .unwrap()
            .to_owned();
        // It was saved with this post id before it was sent.
        let post_id = body["properties"][0]["value"]["postId"].as_str().unwrap();
        let last = i64::try_from(self.posts.lock().unwrap().len()).unwrap();
        let store = open(&self.db).unwrap();
        let saved = (1..=last + 20)
            .filter_map(|id| store.jira_worklog(JiraWorklogId(id)).unwrap())
            .find(|worklog| worklog.post_id == post_id)
            .unwrap();
        assert_eq!(saved.state, JiraWorklogState::Pending);
        drop(store);

        self.posts.lock().unwrap().push((path, body.clone()));
        let next = self.answers.lock().unwrap().pop_front();
        match next.unwrap_or(Answer::Do) {
            Answer::Do => answer(201, &json!({ "id": self.add(&ticket, &body) })),
            Answer::DoAndTimeOut => {
                self.add(&ticket, &body);
                Err(HttpError::Timeout)
            }
            Answer::TimeOut => Err(HttpError::Timeout),
            Answer::Refuse(status) => answer(status, &json!({ "errorMessages": [SEED] })),
            Answer::Crash => panic!("the app died"),
        }
    }

    fn delete(
        &self,
        url: &str,
        _: &[(&str, &str)],
        _: Auth<'_>,
    ) -> Result<HttpResponse, HttpError> {
        self.database_is_free();
        let path = path_of(url);
        let (ticket, id) = path
            .strip_prefix("issue/")
            .and_then(|rest| rest.strip_suffix("?notifyUsers=false"))
            .and_then(|rest| rest.split_once("/worklog/"))
            .unwrap();
        // It was marked before it was sent.
        let store = open(&self.db).unwrap();
        let marked = (1..=20)
            .filter_map(|id| store.jira_worklog(JiraWorklogId(id)).unwrap())
            .find(|worklog| worklog.worklog_id.as_deref() == Some(id))
            .unwrap();
        assert_eq!(marked.state, JiraWorklogState::Unknown);
        drop(store);

        self.removals.lock().unwrap().push(path.clone());
        let next = self.answers.lock().unwrap().pop_front();
        match next.unwrap_or(Answer::Do) {
            Answer::Do if self.take(ticket, id) => {
                Ok(HttpResponse::new(204, Vec::new(), String::new()))
            }
            Answer::Do => answer(404, &json!({ "errorMessages": [SEED] })),
            Answer::DoAndTimeOut => {
                assert!(self.take(ticket, id));
                Err(HttpError::Timeout)
            }
            Answer::TimeOut => Err(HttpError::Timeout),
            Answer::Refuse(status) => answer(status, &json!({ "errorMessages": [SEED] })),
            Answer::Crash => panic!("the app died"),
        }
    }
}

#[derive(Debug)]
struct NoWait;

impl Waiter for NoWait {
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }
    fn wait(&self, _: Duration) {}
}

struct App {
    _dir: tempfile::TempDir,
    db: PathBuf,
    jira: FakeJira,
    credentials: MemoryCredentialStore,
    drafting: Drafting,
    /// The approved entries, in order.
    entries: Vec<i64>,
}

impl App {
    /// One approved hour per item, from 08:00 local time on.
    fn new(entries: usize) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("worklog.db");
        let mut app = Self {
            jira: FakeJira {
                db: db.clone(),
                worklogs: Mutex::default(),
                answers: Mutex::default(),
                posts: Mutex::default(),
                removals: Mutex::default(),
                hides_tickets: false,
            },
            db,
            _dir: dir,
            credentials: MemoryCredentialStore::new(),
            drafting: Drafting::default(),
            entries: Vec::new(),
        };
        app.connect("demo.atlassian.net");
        for n in 0..entries {
            let id = app.add_entry(8 + u32::try_from(n).unwrap(), TimeDelta::hours(1));
            app.entries.push(id);
        }
        app
    }

    fn connect(&mut self, site: &str) {
        let token = Secret::new(TOKEN.to_owned()).unwrap();
        open(&self.db)
            .unwrap()
            .add_jira_connection(
                &mut self.credentials,
                &NewJiraConnection {
                    site,
                    email: EMAIL,
                    jql: "project = DEMO",
                    token: JiraToken {
                        secret: &token,
                        auth_kind: JiraAuthKind::Classic,
                        cloud_id: None,
                        account_id: "a",
                        account_name: "Mia",
                    },
                },
                Utc::now(),
            )
            .unwrap();
    }

    fn disconnect(&mut self) {
        let mut store = open(&self.db).unwrap();
        let id = store.jira_connection().unwrap().unwrap().id;
        store
            .remove_jira_connection(&mut self.credentials, id)
            .unwrap();
    }

    fn add_entry(&self, hour: u32, duration: TimeDelta) -> i64 {
        let date: NaiveDate = DAY.parse().unwrap();
        let start = date
            .and_hms_opt(hour, 0, 0)
            .unwrap()
            .and_local_timezone(Local)
            .unwrap();
        let now = "2026-12-18T00:00:00Z".parse().unwrap();
        let mut store = open(&self.db).unwrap();
        let id = store
            .add_unobserved_time(
                &ReviewDay {
                    day: worklog_core::local_day_bounds(date, &Local).unwrap(),
                    time_zone: "Test/Zone".into(),
                    utc_offset_minutes: start.offset().local_minus_utc() / 60,
                    gap_threshold: TimeDelta::minutes(5),
                    live: None,
                    now,
                },
                UnobservedRange {
                    start: start.to_utc(),
                    end: start.to_utc() + duration,
                },
                &EntryFields {
                    project: None,
                    category: Some(ActivityCategory::PlanningCoordination),
                    note: Some(SEED.into()),
                },
            )
            .unwrap();
        store.approve_allocations(&[id], now).unwrap();
        id.0
    }

    fn reopen(&self, entry: i64) {
        open(&self.db)
            .unwrap()
            .reopen_allocation(AllocationId(entry), Utc::now())
            .unwrap();
    }

    fn with<T>(&mut self, work: impl FnOnce(&Path, &Outside<'_>, &Drafting) -> T) -> T {
        work(
            &self.db,
            &Outside {
                writer: &self.jira,
                http: &self.jira,
                waiter: &NoWait,
                credentials: &mut self.credentials,
            },
            &self.drafting,
        )
    }

    fn prepared(&mut self) -> PreparedView {
        let date: NaiveDate = DAY.parse().unwrap();
        let options = ExportOptions {
            time_zone_name: None,
            gap_threshold: TimeDelta::minutes(5),
            generated_at: Utc::now(),
            generator_version: "test".to_owned(),
        };
        self.with(|db, outside, drafting| {
            let read = read_entries(db, DateRange::new(date, date).unwrap(), &options).unwrap();
            prepare(db, outside, drafting, read, DevelopmentTitles::Exclude).unwrap()
        })
    }

    /// A draft with the first entry on DEMO-12, the second on DEMO-13 and so on.
    fn draft(&mut self) -> u64 {
        let id = draft_id(&self.prepared());
        self.drafting.without_claude(id).unwrap();
        for (n, entry) in self.entries.iter().enumerate() {
            let key = format!("DEMO-{}", 12 + n);
            self.drafting.assign(id, &[*entry], &key, &[]).unwrap();
        }
        id
    }

    fn answers(&self, answers: &[Answer]) {
        *self.jira.answers.lock().unwrap() = answers.iter().copied().collect();
    }

    fn post(&mut self, id: u64, rows: &[RowComment]) -> Result<Vec<PostedRow>, CommandError> {
        let mut reported = Vec::new();
        let results = self.with(|db, outside, drafting| {
            post(db, outside, drafting, id, rows, |row| {
                reported.push(row.clone());
            })
        })?;
        assert_eq!(reported, results);
        Ok(results)
    }

    /// Checks a worklog `after` it was sent.
    fn check(&mut self, id: i64, after: TimeDelta) -> Result<CheckedWorklog, CommandError> {
        let now = Utc::now() + after;
        self.with(|db, outside, drafting| check(db, outside, drafting, JiraWorklogId(id), now))
    }

    fn remove(&mut self, id: i64) -> Result<CheckedWorklog, CommandError> {
        self.with(|db, outside, drafting| remove(db, outside, drafting, JiraWorklogId(id)))
    }

    fn removals(&self) -> usize {
        self.jira.removals.lock().unwrap().len()
    }

    /// With the first entry posted on DEMO-12, as worklog 1.
    fn posted() -> (Self, u64) {
        let mut app = Self::new(1);
        let id = app.draft();
        let results = app.post(id, &rows(&["DEMO-12"])).unwrap();
        assert_eq!(states(&results), [ResultState::Posted]);
        (app, id)
    }

    fn posts(&self) -> usize {
        self.jira.posts.lock().unwrap().len()
    }

    fn state_of(&self, id: i64) -> JiraWorklogState {
        let worklog = open(&self.db).unwrap().jira_worklog(JiraWorklogId(id));
        worklog.unwrap().unwrap().state
    }

    fn marks(&self) -> Vec<WorklogMark> {
        marks(&self.db, &self.entries).unwrap()
    }
}

fn draft_id(view: &PreparedView) -> u64 {
    serde_json::to_value(view).unwrap()["input"]["id"]
        .as_u64()
        .unwrap()
}

fn rows(keys: &[&str]) -> Vec<RowComment> {
    keys.iter()
        .map(|key| RowComment {
            date: DAY.parse().unwrap(),
            ticket_key: (*key).to_owned(),
            comment: format!("{SEED} on {key}"),
        })
        .collect()
}

fn states(results: &[PostedRow]) -> Vec<ResultState> {
    results.iter().map(|row| row.state).collect()
}

fn message<T>(result: Result<T, CommandError>) -> String {
    match result {
        Ok(_) => panic!("expected an error"),
        Err(err) => err.to_string(),
    }
}

#[test]
fn rows_are_posted_with_the_drafts_times_and_marked() {
    let mut app = App::new(2);
    let id = app.draft();
    let results = app.post(id, &rows(&["DEMO-12", "DEMO-13"])).unwrap();
    assert_eq!(states(&results), [ResultState::Posted; 2]);
    assert_eq!(
        serde_json::to_value(&results[0]).unwrap(),
        json!({ "date": DAY, "ticketKey": "DEMO-12", "state": "posted", "message": null,
                "worklogId": 1 })
    );
    let posts = app.jira.posts.lock().unwrap().clone();
    assert_eq!(posts.len(), 2);
    assert!(posts[0].0.starts_with("issue/DEMO-12/worklog"));
    let started = posts[0].1["started"].as_str().unwrap();
    assert!(started.starts_with("2026-12-07T08:00:00.000"), "{started}");
    assert_eq!(posts[0].1["timeSpentSeconds"], 3600);
    assert_eq!(
        posts[0].1["comment"]["content"][0]["content"][0]["text"],
        format!("{SEED} on DEMO-12")
    );

    let marks = app.marks();
    assert_eq!(marks.len(), 2);
    assert_eq!(marks[1].ticket_key, "DEMO-13");
    assert!(marks[1].confirmed && !marks[1].changed);

    app.reopen(app.entries[1]);
    assert!(app.marks()[1].changed);
}

#[test]
fn logged_entries_are_not_offered_or_sent_again() {
    let mut app = App::new(2);
    let id = app.draft();
    app.post(id, &rows(&["DEMO-12"])).unwrap();

    // From the same draft.
    let results = app.post(id, &rows(&["DEMO-12", "DEMO-13"])).unwrap();
    assert_eq!(
        states(&results),
        [ResultState::NotSent, ResultState::Posted]
    );
    let why = results[0].message.as_ref().unwrap();
    assert!(why.contains("already logged to DEMO-12"), "{why}");
    assert_eq!(app.posts(), 2);

    // In a new one.
    let view = serde_json::to_value(app.prepared()).unwrap();
    assert_eq!(view["entries"], json!([]));
    assert_eq!(view["days"][0]["approvedMs"], 0);
    assert_eq!(view["logged"][0]["id"], app.entries[0]);
    assert_eq!(view["logged"][0]["ticketKey"], "DEMO-12");
    assert_eq!(view["logged"][0]["confirmed"], true);
    assert_eq!(view["logged"][1]["startTime"], "09:00");
}

#[test]
fn a_timeout_is_unknown_ends_the_batch_and_is_found_by_the_check() {
    let mut app = App::new(3);
    let id = app.draft();
    app.answers(&[Answer::Do, Answer::DoAndTimeOut]);
    let results = app
        .post(id, &rows(&["DEMO-12", "DEMO-13", "DEMO-14"]))
        .unwrap();
    assert_eq!(
        states(&results),
        [
            ResultState::Posted,
            ResultState::Unknown,
            ResultState::NotSent
        ]
    );
    assert_eq!(app.posts(), 2, "no second request");
    let unknown = results[1].worklog_id.unwrap();
    assert!(!app.marks()[1].confirmed);

    // It is not sent again, from this draft or a new one.
    let again = app.post(id, &rows(&["DEMO-13"])).unwrap();
    assert_eq!(states(&again), [ResultState::NotSent]);
    let view = serde_json::to_value(app.prepared()).unwrap();
    assert_eq!(view["logged"][1]["confirmed"], false);
    assert_eq!(app.posts(), 2);

    let checked = app.check(unknown, TimeDelta::zero()).unwrap();
    assert_eq!(checked.state, ResultState::Posted);
    assert!(app.marks()[1].confirmed);
    // A second check asks nothing.
    app.jira.hides_tickets = true;
    let checked = app.check(unknown, TimeDelta::zero()).unwrap();
    assert_eq!(checked.state, ResultState::Posted);
}

#[test]
fn a_worklog_that_is_not_there_can_be_sent_again_after_a_minute() {
    let mut app = App::new(1);
    let id = app.draft();
    app.answers(&[Answer::TimeOut]);
    let results = app.post(id, &rows(&["DEMO-12"])).unwrap();
    let unknown = results[0].worklog_id.unwrap();

    let early = app.check(unknown, TimeDelta::seconds(30)).unwrap();
    assert_eq!(early.state, ResultState::Unknown);
    assert_eq!(app.state_of(unknown), JiraWorklogState::Unknown);

    let later = app.check(unknown, TimeDelta::minutes(2)).unwrap();
    assert_eq!(later.state, ResultState::Failed);
    assert!(app.marks().is_empty());

    let results = app.post(id, &rows(&["DEMO-12"])).unwrap();
    assert_eq!(states(&results), [ResultState::Posted]);
    let posts = app.jira.posts.lock().unwrap();
    assert_ne!(posts[0].1["properties"], posts[1].1["properties"]);
}

#[test]
fn a_check_without_an_answer_changes_nothing() {
    let mut app = App::new(1);
    let id = app.draft();
    app.answers(&[Answer::TimeOut]);
    let results = app.post(id, &rows(&["DEMO-12"])).unwrap();
    let unknown = results[0].worklog_id.unwrap();
    let later = TimeDelta::hours(1);

    app.jira.hides_tickets = true;
    assert!(app.check(unknown, later).is_err());
    app.jira.hides_tickets = false;
    app.disconnect();
    assert!(app.check(unknown, later).is_err());
    app.connect("other.atlassian.net");
    assert!(message(app.check(unknown, later)).contains("demo.atlassian.net"));
    assert!(message(app.check(99, later)).contains("does not exist"));
    assert_eq!(app.state_of(unknown), JiraWorklogState::Unknown);
}

#[test]
fn a_crash_between_saving_and_the_answer_is_unknown_after_the_start() {
    let mut app = App::new(1);
    let id = app.draft();
    app.answers(&[Answer::Crash]);
    let died = catch_unwind(AssertUnwindSafe(|| app.post(id, &rows(&["DEMO-12"]))));
    assert!(died.is_err());
    assert_eq!(app.state_of(1), JiraWorklogState::Pending);

    let changed = open(&app.db)
        .unwrap()
        .mark_interrupted_jira_worklogs(Utc::now())
        .unwrap();
    assert_eq!(changed, 1);
    assert_eq!(app.state_of(1), JiraWorklogState::Unknown);
    let results = app.post(id, &rows(&["DEMO-12"])).unwrap();
    assert_eq!(states(&results), [ResultState::NotSent]);
    assert_eq!(app.posts(), 1);
}

#[test]
fn a_second_click_sends_nothing() {
    let mut app = App::new(1);
    let id = app.draft();
    let rows = rows(&["DEMO-12"]);
    let mut refused = Vec::new();
    app.with(|db, outside, drafting| {
        post(db, outside, drafting, id, &rows, |_| {
            let second = post(db, outside, drafting, id, &rows, |_| ());
            refused.push(message(second));
            let now = Utc::now();
            refused.push(message(check(db, outside, drafting, JiraWorklogId(1), now)));
        })
    })
    .unwrap();
    assert_eq!(refused.len(), 2);
    assert!(refused.iter().all(|why| why.contains("already being")));
    assert_eq!(app.posts(), 1);
}

#[test]
fn a_refusal_of_one_worklog_does_not_stop_the_rest_but_a_shared_one_does() {
    for (status, sent) in [(400, 3), (404, 3), (413, 3), (401, 1), (403, 1), (500, 1)] {
        let mut app = App::new(3);
        let id = app.draft();
        app.answers(&[Answer::Refuse(status)]);
        let results = app
            .post(id, &rows(&["DEMO-12", "DEMO-13", "DEMO-14"]))
            .unwrap();
        assert_eq!(app.posts(), sent, "{status}");
        let first = if status == 500 {
            ResultState::Unknown
        } else {
            ResultState::Failed
        };
        let rest = if sent == 3 {
            ResultState::Posted
        } else {
            ResultState::NotSent
        };
        assert_eq!(states(&results), [first, rest, rest], "{status}");
        for row in &results {
            assert!(!row.message.as_deref().unwrap_or_default().contains(SEED));
        }
        // What was refused or not sent is free; what is unknown stays locked.
        let left: Vec<RowComment> = results
            .iter()
            .filter(|row| matches!(row.state, ResultState::Failed | ResultState::NotSent))
            .flat_map(|row| rows(&[row.ticket_key.as_str()]))
            .collect();
        let again = app.post(id, &left).unwrap();
        assert!(again.iter().all(|row| row.state == ResultState::Posted));
    }
}

#[test]
fn stopping_or_closing_ends_the_batch_before_the_next_worklog() {
    for close in [false, true] {
        let mut app = App::new(2);
        let id = app.draft();
        let rows = rows(&["DEMO-12", "DEMO-13"]);
        let results = app.with(|db, outside, drafting| {
            post(db, outside, drafting, id, &rows, |_| {
                if close {
                    drafting.close(id);
                } else {
                    drafting.stop_posting();
                }
            })
        });
        assert_eq!(
            states(&results.unwrap()),
            [ResultState::Posted, ResultState::NotSent]
        );
        assert_eq!(app.posts(), 1);
        // The next batch is not stopped.
        if !close {
            let results = app.post(id, &rows[1..]).unwrap();
            assert_eq!(states(&results), [ResultState::Posted]);
        }
    }
}

#[test]
fn entries_changed_since_the_draft_are_not_sent() {
    let mut app = App::new(2);
    let id = app.draft();
    app.reopen(app.entries[0]);
    let results = app.post(id, &rows(&["DEMO-12", "DEMO-13"])).unwrap();
    assert_eq!(
        states(&results),
        [ResultState::NotSent, ResultState::Posted]
    );
    assert!(results[0].message.as_ref().unwrap().contains("reopened"));

    // Approved again: the draft does not know what was approved.
    open(&app.db)
        .unwrap()
        .approve_allocations(&[AllocationId(app.entries[0])], Utc::now())
        .unwrap();
    let results = app.post(id, &rows(&["DEMO-12"])).unwrap();
    assert_eq!(states(&results), [ResultState::NotSent]);
    assert_eq!(app.posts(), 1);
}

#[test]
fn unusable_rows_refuse_the_whole_batch() {
    let mut app = App::new(1);
    let short = app.add_entry(12, TimeDelta::seconds(20));
    app.entries.push(short);
    let id = app.draft();
    let mut long = rows(&["DEMO-12"]);
    long[0].comment = "x".repeat(1001);
    let mut other_day = rows(&["DEMO-12"]);
    other_day[0].date = "2026-12-08".parse().unwrap();
    for (wanted, why) in [
        (rows(&[]), "at least one worklog"),
        (rows(&["DEMO-12", "DEMO-13"]), "one minute"),
        (rows(&["DEMO-12", "DEMO-14"]), "not part"),
        (rows(&["DEMO-12", "DEMO-12"]), "twice"),
        (long, "1000 characters"),
        (other_day, "not part"),
    ] {
        let err = message(app.post(id, &wanted));
        assert!(err.contains(why), "{err}");
    }
    assert!(message(app.post(id + 1, &rows(&["DEMO-12"]))).contains("no longer open"));
    app.prepared();
    assert!(message(app.post(id, &rows(&["DEMO-12"]))).contains("no longer open"));
    assert_eq!(app.posts(), 0);
    assert!(app.marks().is_empty(), "nothing was saved");
}

#[test]
fn a_draft_belongs_to_the_connection_it_was_made_with() {
    let mut app = App::new(1);
    let id = app.draft();
    app.disconnect();
    app.connect("other.atlassian.net");
    let err = message(app.post(id, &rows(&["DEMO-12"])));
    assert!(err.contains("connection has changed"), "{err}");
    assert_eq!(app.posts(), 0);
}

// ----- removing --------------------------------------------------------------------------

#[test]
fn a_removed_worklog_is_gone_and_its_entries_can_be_logged_again() {
    let (mut app, id) = App::posted();
    let mark = serde_json::to_value(&app.marks()[0]).unwrap();
    assert_eq!(
        mark,
        json!({ "entryId": app.entries[0], "worklogId": 1, "ticketKey": "DEMO-12",
                "confirmed": true, "removing": false, "changed": false,
                "site": "demo.atlassian.net", "date": DAY, "seconds": 3600, "entryCount": 1 })
    );
    let removed = app.remove(1).unwrap();
    assert_eq!(removed, checked(ResultState::Removed, None));
    assert_eq!(app.state_of(1), JiraWorklogState::Removed);
    assert!(app.marks().is_empty());
    let path = app.jira.removals.lock().unwrap()[0].clone();
    assert!(path.starts_with("issue/DEMO-12/worklog/10"), "{path}");
    assert!(app.jira.worklogs.lock().unwrap().is_empty());

    // Not twice, and a check asks nothing.
    assert!(message(app.remove(1)).contains("only a worklog that is in Jira"));
    app.jira.hides_tickets = true;
    let again = app.check(1, TimeDelta::zero()).unwrap();
    assert_eq!(again.state, ResultState::Removed);
    assert_eq!(app.removals(), 1);

    let results = app.post(id, &rows(&["DEMO-12"])).unwrap();
    assert_eq!(states(&results), [ResultState::Posted]);
    assert_eq!(app.marks()[0].worklog_id, 2);
}

#[test]
fn an_unclear_removal_stays_locked_until_the_check_says_that_it_is_gone() {
    let (mut app, id) = App::posted();
    app.answers(&[Answer::DoAndTimeOut]);
    let unclear = app.remove(1).unwrap();
    assert_eq!(unclear.state, ResultState::Unknown);
    assert!(unclear.message.unwrap().contains("Check in Jira"));
    let marks = app.marks();
    assert!(marks[0].removing && !marks[0].confirmed);

    // Neither logged again nor removed again.
    let results = app.post(id, &rows(&["DEMO-12"])).unwrap();
    assert_eq!(states(&results), [ResultState::NotSent]);
    assert!(app.remove(1).is_err());
    assert_eq!((app.posts(), app.removals()), (1, 1));

    // A check without an answer changes nothing.
    app.jira.hides_tickets = true;
    assert!(app.check(1, TimeDelta::hours(1)).is_err());
    assert!(app.marks()[0].removing);
    app.jira.hides_tickets = false;

    let gone = app.check(1, TimeDelta::zero()).unwrap();
    assert_eq!(gone.state, ResultState::Removed);
    let results = app.post(id, &rows(&["DEMO-12"])).unwrap();
    assert_eq!(states(&results), [ResultState::Posted]);
}

#[test]
fn a_removal_that_did_not_happen_is_posted_again_after_a_minute() {
    for lost in [Answer::TimeOut, Answer::Refuse(500), Answer::Refuse(408)] {
        let (mut app, _) = App::posted();
        app.answers(&[lost]);
        assert_eq!(app.remove(1).unwrap().state, ResultState::Unknown);
        let early = app.check(1, TimeDelta::seconds(30)).unwrap();
        assert_eq!(early.state, ResultState::Unknown);
        assert_eq!(app.state_of(1), JiraWorklogState::Unknown);
        let later = app.check(1, TimeDelta::minutes(2)).unwrap();
        assert_eq!(later.state, ResultState::Posted);
        let marks = app.marks();
        assert!(marks[0].confirmed && !marks[0].removing);
        // It kept its id, so it can be removed now.
        assert_eq!(app.remove(1).unwrap().state, ResultState::Removed);
    }
}

#[test]
fn a_refused_removal_leaves_the_worklog_posted() {
    for status in [400, 401, 403, 409] {
        let (mut app, _) = App::posted();
        app.answers(&[Answer::Refuse(status)]);
        let why = message(app.remove(1));
        assert!(why.contains(&status.to_string()), "{why}");
        assert!(!why.contains(SEED));
        assert_eq!(app.state_of(1), JiraWorklogState::Posted);
        assert_eq!(app.removals(), 1);
        assert_eq!(app.remove(1).unwrap().state, ResultState::Removed);
    }
}

#[test]
fn a_404_frees_the_entries_only_when_the_worklog_is_seen_to_be_gone() {
    let (mut app, _) = App::posted();
    app.jira.hides_tickets = true;
    app.answers(&[Answer::Refuse(404)]);
    assert!(message(app.remove(1)).contains("404"));
    app.jira.hides_tickets = false;
    app.answers(&[Answer::Refuse(404)]);
    assert!(app.remove(1).is_err(), "it is still in the list");
    assert_eq!(app.state_of(1), JiraWorklogState::Posted);

    // Removed or moved in Jira itself.
    app.jira.worklogs.lock().unwrap().clear();
    let gone = app.remove(1).unwrap();
    assert_eq!(gone.state, ResultState::Removed);
    assert!(gone.message.unwrap().contains("no longer on DEMO-12"));
    assert!(app.marks().is_empty());
}

#[test]
fn only_a_posted_worklog_of_the_connected_site_is_removed() {
    let mut app = App::new(1);
    assert!(app.remove(1).is_err(), "there is none");
    let id = app.draft();
    app.answers(&[Answer::Refuse(400), Answer::TimeOut]);
    app.post(id, &rows(&["DEMO-12"])).unwrap();
    app.post(id, &rows(&["DEMO-12"])).unwrap();
    assert_eq!(app.state_of(1), JiraWorklogState::Failed);
    assert_eq!(app.state_of(2), JiraWorklogState::Unknown);
    assert!(app.remove(1).is_err());
    assert!(app.remove(2).is_err());

    let (mut app, _) = App::posted();
    app.disconnect();
    assert!(app.remove(1).is_err());
    // The new connection gets the id of the old one.
    app.connect("other.atlassian.net");
    assert!(message(app.remove(1)).contains("demo.atlassian.net"));
    assert_eq!(app.removals(), 0);
    assert_eq!(app.state_of(1), JiraWorklogState::Posted);
    app.disconnect();
    app.connect("demo.atlassian.net");
    assert_eq!(app.remove(1).unwrap().state, ResultState::Removed);
}

#[test]
fn a_crash_during_a_removal_is_unknown_and_can_be_checked() {
    let (mut app, _) = App::posted();
    app.answers(&[Answer::Crash]);
    let died = catch_unwind(AssertUnwindSafe(|| app.remove(1)));
    assert!(died.is_err());
    assert_eq!(app.state_of(1), JiraWorklogState::Unknown);
    assert!(app.marks()[0].removing);
    let later = app.check(1, TimeDelta::minutes(2)).unwrap();
    assert_eq!(later.state, ResultState::Posted);
}

#[test]
fn nothing_is_removed_while_worklogs_are_posted_checked_or_removed() {
    let (mut app, _) = App::posted();
    let refused = app.with(|db, outside, drafting| {
        let _running = drafting.start_posting().unwrap();
        message(remove(db, outside, drafting, JiraWorklogId(1)))
    });
    assert!(refused.contains("already being"), "{refused}");
    assert_eq!(app.removals(), 0);
    assert_eq!(app.state_of(1), JiraWorklogState::Posted);
}

#[test]
fn quitting_knows_whether_posting_runs() {
    let drafting = Drafting::default();
    assert!(!drafting.is_posting());
    let running = drafting.start_posting().unwrap();
    assert!(drafting.is_posting());
    drop(running);
    assert!(!drafting.is_posting());

    let died = catch_unwind(AssertUnwindSafe(|| {
        let _running = drafting.start_posting().unwrap();
        panic!("crash while posting");
    }));
    assert!(died.is_err());
    assert!(!drafting.is_posting());
}

#[test]
fn time_already_logged_on_the_ticket_that_day_is_found() {
    let mut app = App::new(2);
    let id = app.draft();
    let started = |app: &App| {
        let to_post = app.drafting.to_post(id, &rows(&["DEMO-12"])).unwrap();
        to_post.rows[0].row.started.clone()
    };
    let today = started(&app);
    let before = today.replace("12-07", "12-06");
    for (ticket, started, seconds) in [
        ("DEMO-12", &today, 600),
        ("DEMO-12", &today, 300),
        ("DEMO-12", &before, 7200),
        ("DEMO-14", &today, 7200),
    ] {
        let body = json!({ "started": started, "timeSpentSeconds": seconds, "properties": [] });
        app.jira.add(ticket, &body);
    }
    let wanted = rows(&["DEMO-12", "DEMO-13"]);
    let logged = app
        .with(|db, outside, drafting| logged_time(db, outside, drafting, id, &wanted))
        .unwrap();
    assert_eq!(
        logged,
        [LoggedTime {
            date: DAY.parse().unwrap(),
            ticket_key: "DEMO-12".to_owned(),
            seconds: 900,
        }]
    );
}

#[test]
fn a_day_is_the_one_in_the_worklogs_own_offset() {
    let day = day_of("2026-12-07T01:30:00.000+0700").unwrap();
    assert_eq!(day.start.to_rfc3339(), "2026-12-06T17:00:00+00:00");
    assert_eq!(day.end - day.start, TimeDelta::days(1));
    assert_eq!(day_of("2026-12-07"), None);
}

#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl Write for Log {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// In a process of its own: `tracing` decides once per process whether a message is wanted.
#[test]
fn logs_hold_counts_only() {
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "posting::tests::logs_of_posting", "--ignored"])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("1 passed"), "{text}");
}

#[test]
#[ignore = "run by logs_hold_counts_only"]
fn logs_of_posting() {
    let log = Log::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    tracing::subscriber::with_default(subscriber, || {
        let mut app = App::new(4);
        let id = app.draft();
        app.answers(&[Answer::Do, Answer::Refuse(400), Answer::DoAndTimeOut]);
        let wanted = rows(&["DEMO-12", "DEMO-13", "DEMO-14", "DEMO-15"]);
        app.with(|db, outside, drafting| logged_time(db, outside, drafting, id, &wanted))
            .unwrap();
        let results = app.post(id, &wanted).unwrap();
        let unknown = results[2].worklog_id.unwrap();
        app.check(unknown, TimeDelta::zero()).unwrap();
        // Refused, not found on a hidden ticket, unclear and checked.
        app.answers(&[
            Answer::Refuse(403),
            Answer::Refuse(404),
            Answer::DoAndTimeOut,
        ]);
        app.remove(unknown).unwrap_err();
        app.jira.hides_tickets = true;
        app.remove(unknown).unwrap_err();
        app.jira.hides_tickets = false;
        app.remove(unknown).unwrap();
        app.check(unknown, TimeDelta::zero()).unwrap();
        app.remove(results[0].worklog_id.unwrap()).unwrap();
    });
    let log = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
    for expected in [
        "posted=1 failed=1 unknown=1 not_sent=1",
        "checked a worklog found=true",
        "removed=false unknown=true",
        "removed=true unknown=false",
        "checked a removal there=false",
    ] {
        assert!(log.contains(expected), "{expected} in {log}");
    }
    for private in [SEED, TOKEN, EMAIL, "Mia", "DEMO", "atlassian"] {
        assert!(!log.contains(private), "{private} in {log}");
    }
}
