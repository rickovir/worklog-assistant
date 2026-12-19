//! A scripted GitHub for deterministic tests: no network, no sleeping.
#![allow(dead_code, reason = "each test binary uses a different part")]

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use chrono::{DateTime, TimeZone, Utc};
use serde_json::{Value, json};
use worklog_credentials::{CredentialName, CredentialProvider, MemoryCredentialStore, Secret};
use worklog_evidence::{ProviderAccount, RemoteRepositoryKey};
use worklog_github::{API_BASE, GitHubApi, SyncOptions, WaitPolicy, Waiter, sync_github};
use worklog_http::{Auth, HttpClient, HttpError, HttpResponse};
use worklog_storage::{EvidenceSourceId, NewEvidenceSource, SqliteStore};

pub const TOKEN: &str = "github_pat_TestTokenMustNeverLeak_0123456789";
pub const ME: u64 = 7;
pub const COLLEAGUE: u64 = 99;
pub const COLLEAGUE_EMAIL: &str = "colleague@corp.example";
pub const REPO: &str = "acme/app";

pub fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 9, 12, 0, 0).unwrap()
}

pub fn days_ago(days: i64) -> String {
    (now() - chrono::Duration::days(days)).to_rfc3339()
}

pub fn hours_ago(hours: i64) -> String {
    (now() - chrono::Duration::hours(hours)).to_rfc3339()
}

pub fn user(id: u64) -> Value {
    let login = if id == ME { "me" } else { "colleague" };
    json!({ "id": id, "login": login, "type": "User" })
}

pub fn key(path: &str) -> RemoteRepositoryKey {
    RemoteRepositoryKey::from_remote_url(&format!("https://github.com/{path}")).unwrap()
}

pub fn ok(body: Value) -> HttpResponse {
    HttpResponse::new(
        200,
        vec![("x-ratelimit-remaining".to_owned(), "4999".to_owned())],
        body.to_string(),
    )
}

pub fn status(code: u16, headers: &[(&str, &str)], message: &str) -> HttpResponse {
    HttpResponse::new(
        code,
        headers
            .iter()
            .map(|(n, v)| ((*n).to_owned(), (*v).to_owned()))
            .collect(),
        json!({ "message": message }).to_string(),
    )
}

pub fn page(body: Value, next: Option<&str>) -> HttpResponse {
    let mut headers = vec![("x-ratelimit-remaining".to_owned(), "4999".to_owned())];
    if let Some(next) = next {
        headers.push((
            "Link".to_owned(),
            format!("<{API_BASE}{next}>; rel=\"next\""),
        ));
    }
    HttpResponse::new(200, headers, body.to_string())
}

/// Answers by path and query. Each route holds a queue of answers; the last one
/// repeats. Unknown routes answer 404 and are remembered.
#[derive(Debug, Default)]
pub struct FakeGitHub {
    routes: Mutex<HashMap<String, Vec<Result<HttpResponse, HttpError>>>>,
    pub requests: Mutex<Vec<String>>,
    pub unknown: Mutex<Vec<String>>,
    pub bad_token: Mutex<bool>,
}

impl FakeGitHub {
    pub fn on(&self, path: &str, response: HttpResponse) -> &Self {
        self.routes
            .lock()
            .unwrap()
            .entry(path.to_owned())
            .or_default()
            .push(Ok(response));
        self
    }

    pub fn fail(&self, path: &str, error: HttpError) -> &Self {
        self.routes
            .lock()
            .unwrap()
            .entry(path.to_owned())
            .or_default()
            .push(Err(error));
        self
    }

    /// Replaces every answer of a route with an error.
    pub fn set_fail(&self, path: &str, error: HttpError) -> &Self {
        self.routes
            .lock()
            .unwrap()
            .insert(path.to_owned(), vec![Err(error)]);
        self
    }

    /// Replaces every answer of a route.
    pub fn set(&self, path: &str, response: HttpResponse) -> &Self {
        self.routes
            .lock()
            .unwrap()
            .insert(path.to_owned(), vec![Ok(response)]);
        self
    }

    pub fn count(&self, prefix: &str) -> usize {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.starts_with(prefix))
            .count()
    }

    pub fn clear_requests(&self) {
        self.requests.lock().unwrap().clear();
    }
}

impl HttpClient for FakeGitHub {
    fn get(
        &self,
        url: &str,
        headers: &[(&str, &str)],
        auth: Option<Auth<'_>>,
    ) -> Result<HttpResponse, HttpError> {
        assert!(url.starts_with(API_BASE), "only api.github.com: {url}");
        assert!(
            headers
                .iter()
                .any(|(n, v)| *n == "X-GitHub-Api-Version" && *v == "2022-11-28"),
            "versioned API"
        );
        if !matches!(auth, Some(Auth::Bearer(token)) if token.expose() == TOKEN) {
            *self.bad_token.lock().unwrap() = true;
        }
        let path = &url[API_BASE.len()..];
        self.requests.lock().unwrap().push(path.to_owned());
        let mut routes = self.routes.lock().unwrap();
        match routes.get_mut(path) {
            Some(queue) if queue.len() > 1 => queue.remove(0),
            Some(queue) => queue[0].clone(),
            None => {
                self.unknown.lock().unwrap().push(path.to_owned());
                Ok(status(404, &[], "Not Found"))
            }
        }
    }
}

/// A clock that moves only when waited on.
#[derive(Debug)]
pub struct FakeWaiter {
    pub now: Cell<DateTime<Utc>>,
    pub waits: RefCell<Vec<Duration>>,
}

impl Default for FakeWaiter {
    fn default() -> Self {
        Self {
            now: Cell::new(now()),
            waits: RefCell::new(Vec::new()),
        }
    }
}

impl Waiter for FakeWaiter {
    fn now(&self) -> DateTime<Utc> {
        self.now.get()
    }

    fn wait(&self, duration: Duration) {
        self.waits.borrow_mut().push(duration);
        self.now
            .set(self.now.get() + chrono::Duration::from_std(duration).unwrap());
    }
}

pub struct World {
    pub store: SqliteStore,
    pub credentials: MemoryCredentialStore,
    pub github: FakeGitHub,
    pub waiter: FakeWaiter,
    pub source: EvidenceSourceId,
}

impl World {
    pub fn new() -> Self {
        Self::with_store(SqliteStore::open_in_memory().unwrap())
    }

    /// A world whose database is a file, so tests can read its bytes.
    pub fn on_disk(path: &std::path::Path) -> Self {
        Self::with_store(
            SqliteStore::open(
                path,
                worklog_storage::OpenMode::ReadWriteMigrate,
                worklog_storage::StoreOptions::default(),
            )
            .unwrap(),
        )
    }

    fn with_store(mut store: SqliteStore) -> Self {
        let mut credentials = MemoryCredentialStore::new();
        let source = add_connection(&mut store, &mut credentials, "github.com");
        store
            .add_source_repository(source, &key(REPO), now())
            .unwrap();
        let world = Self {
            store,
            credentials,
            github: FakeGitHub::default(),
            waiter: FakeWaiter::default(),
            source,
        };
        world.github.on("/user", ok(user(ME)));
        world.github.on(
            &format!("/repos/{REPO}"),
            ok(json!({ "id": 555, "full_name": REPO,
                       "html_url": format!("https://github.com/{REPO}"), "private": true })),
        );
        world
    }

    /// Every stored item's current revision, oldest first.
    pub fn evidence(&self) -> Vec<worklog_storage::StoredEvidence> {
        self.store
            .current_evidence_between(
                Utc.with_ymd_and_hms(2000, 1, 1, 0, 0, 0).unwrap(),
                Utc.with_ymd_and_hms(2100, 1, 1, 0, 0, 0).unwrap(),
            )
            .unwrap()
    }

    /// Stored items of one kind.
    pub fn of_kind(
        &self,
        kind: worklog_evidence::EvidenceKind,
    ) -> Vec<worklog_storage::StoredEvidence> {
        self.evidence()
            .into_iter()
            .filter(|e| e.revision.item().kind() == kind)
            .collect()
    }

    pub fn sync(&mut self) -> worklog_github::GitHubSyncReport {
        self.sync_source(self.source)
    }

    pub fn sync_source(&mut self, source: EvidenceSourceId) -> worklog_github::GitHubSyncReport {
        let token = self
            .store
            .connection_secret(&self.credentials, source)
            .unwrap()
            .unwrap();
        let policy = WaitPolicy::default();
        let api = GitHubApi::new(&self.github, &token, &self.waiter, policy);
        sync_github(&mut self.store, &api, source, SyncOptions::default()).unwrap()
    }
}

pub fn add_connection(
    store: &mut SqliteStore,
    credentials: &mut MemoryCredentialStore,
    id: &str,
) -> EvidenceSourceId {
    let name = CredentialName::new(CredentialProvider::GitHub, id).unwrap();
    let source = NewEvidenceSource::github(
        ProviderAccount {
            user_id: ME,
            login: "me".to_owned(),
        },
        name,
    );
    store
        .add_connection(
            credentials,
            &source,
            &Secret::new(TOKEN.to_owned()).unwrap(),
            now(),
        )
        .unwrap()
}

/// A pull request as `GET /repos/{owner}/{repo}/pulls` lists it.
pub fn pr(id: u64, number: u64, author: u64, updated: &str) -> Value {
    json!({
        "id": id, "number": number, "state": "open", "title": format!("PR {number}"),
        "html_url": format!("https://github.com/{REPO}/pull/{number}"),
        "user": user(author),
        "body": "Description written by the author.",
        "created_at": days_ago(3), "updated_at": updated,
        "closed_at": null, "merged_at": null, "draft": false,
        "head": { "ref": "feature", "repo": { "id": 555, "full_name": REPO,
                  "html_url": format!("https://github.com/{REPO}") } },
        "base": { "ref": "main", "repo": { "id": 555, "full_name": REPO,
                  "html_url": format!("https://github.com/{REPO}") } },
        "requested_reviewers": [],
        "patch_url": format!("https://github.com/{REPO}/pull/{number}.patch")
    })
}

pub fn pulls_path() -> String {
    format!("/repos/{REPO}/pulls?state=all&sort=updated&direction=desc&per_page=100")
}

pub fn pr_path(number: u64, what: &str) -> String {
    let kind = if matches!(what, "reviews" | "comments_diff" | "commits") {
        "pulls"
    } else {
        "issues"
    };
    let what = if what == "comments_diff" {
        "comments"
    } else {
        what
    };
    format!("/repos/{REPO}/{kind}/{number}/{what}?per_page=100")
}

/// Registers empty reviews, comments, timeline and commits for a pull request.
pub fn quiet_pr(github: &FakeGitHub, number: u64) {
    for what in [
        "reviews",
        "comments_diff",
        "comments",
        "timeline",
        "commits",
    ] {
        github.on(&pr_path(number, what), ok(json!([])));
    }
}
