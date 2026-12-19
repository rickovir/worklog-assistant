//! A scripted GitLab Self-Managed instance for deterministic tests: no network, no
//! sleeping. The default instance has a non-default port and a path prefix.
#![allow(dead_code, reason = "each test binary uses a different part")]

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use chrono::{DateTime, TimeZone, Utc};
use serde_json::{Value, json};
use worklog_credentials::{CredentialName, CredentialProvider, MemoryCredentialStore, Secret};
use worklog_evidence::{GitLabInstance, ProviderAccount, RemoteRepositoryKey};
use worklog_gitlab::{GitLabApi, GitLabSyncReport, SyncOptions, WaitPolicy, Waiter, sync_gitlab};
use worklog_http::{Auth, HttpClient, HttpError, HttpResponse};
use worklog_storage::{EvidenceSourceId, NewEvidenceSource, SqliteStore};

pub const TOKEN: &str = "glpat-TestTokenMustNeverLeak_0123456789";
pub const BASE: &str = "https://scm.example.com:8443/gitlab";
pub const ME: u64 = 7;
pub const COLLEAGUE: u64 = 99;
pub const COLLEAGUE_EMAIL: &str = "colleague@corp.example";
pub const PROJECT: &str = "acme/app";
pub const PROJECT_ID: u64 = 555;

pub fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 9, 12, 0, 0).unwrap()
}

pub fn days_ago(days: i64) -> String {
    (now() - chrono::Duration::days(days)).to_rfc3339()
}

pub fn hours_ago(hours: i64) -> String {
    (now() - chrono::Duration::hours(hours)).to_rfc3339()
}

pub fn minutes_ago(minutes: i64) -> String {
    (now() - chrono::Duration::minutes(minutes)).to_rfc3339()
}

pub fn instance() -> GitLabInstance {
    GitLabInstance::from_base_url(BASE).unwrap()
}

pub fn root(base: &str) -> String {
    format!("{base}/api/v4")
}

/// A user as GitLab embeds one. `public_email` is present and must never be stored.
pub fn user(id: u64) -> Value {
    let (username, email) = if id == ME {
        ("me", "me@corp.example")
    } else {
        ("colleague", COLLEAGUE_EMAIL)
    };
    json!({ "id": id, "username": username, "name": "Full Name", "state": "active",
            "public_email": email, "avatar_url": "https://scm.example.com/a.png" })
}

pub fn key(path: &str) -> RemoteRepositoryKey {
    RemoteRepositoryKey::from_remote_url(&format!("{BASE}/{path}")).unwrap()
}

pub fn ok(body: Value) -> HttpResponse {
    HttpResponse::new(
        200,
        vec![("ratelimit-remaining".to_owned(), "599".to_owned())],
        body.to_string(),
    )
}

pub fn status(code: u16, headers: &[(&str, &str)], body: Value) -> HttpResponse {
    HttpResponse::new(
        code,
        headers
            .iter()
            .map(|(n, v)| ((*n).to_owned(), (*v).to_owned()))
            .collect(),
        body.to_string(),
    )
}

/// A page with `X-Next-Page`.
pub fn page(body: Value, next: Option<u32>) -> HttpResponse {
    HttpResponse::new(
        200,
        vec![
            ("ratelimit-remaining".to_owned(), "599".to_owned()),
            (
                "x-next-page".to_owned(),
                next.map(|n| n.to_string()).unwrap_or_default(),
            ),
        ],
        body.to_string(),
    )
}

type Answer = Result<HttpResponse, HttpError>;

/// Answers by instance root, path and query (without `updated_after`, which is
/// recorded). Each route holds a queue of answers; the last one repeats. Unknown routes
/// answer 404 and are remembered.
#[derive(Debug, Default)]
pub struct FakeGitLab {
    routes: Mutex<HashMap<String, Vec<Answer>>>,
    pub requests: Mutex<Vec<String>>,
    pub unknown: Mutex<Vec<String>>,
    pub updated_after: Mutex<Vec<String>>,
    pub tokens: Mutex<Vec<String>>,
}

fn full(path: &str) -> String {
    if path.starts_with("https://") {
        path.to_owned()
    } else {
        format!("{}{path}", root(BASE))
    }
}

impl FakeGitLab {
    fn push(&self, path: &str, answer: Answer, replace: bool) -> &Self {
        let mut routes = self.routes.lock().unwrap();
        if replace {
            routes.insert(full(path), vec![answer]);
        } else {
            routes.entry(full(path)).or_default().push(answer);
        }
        self
    }

    /// Queues an answer for a path on the default instance (or a full URL).
    pub fn on(&self, path: &str, response: HttpResponse) -> &Self {
        self.push(path, Ok(response), false)
    }

    pub fn fail(&self, path: &str, error: HttpError) -> &Self {
        self.push(path, Err(error), false)
    }

    /// Replaces every answer of a route.
    pub fn set(&self, path: &str, response: HttpResponse) -> &Self {
        self.push(path, Ok(response), true)
    }

    pub fn set_fail(&self, path: &str, error: HttpError) -> &Self {
        self.push(path, Err(error), true)
    }

    /// Requests whose path (after the default root) starts with `prefix`.
    pub fn count(&self, prefix: &str) -> usize {
        let prefix = full(prefix);
        self.requests
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.starts_with(&prefix))
            .count()
    }

    pub fn clear_requests(&self) {
        self.requests.lock().unwrap().clear();
        self.updated_after.lock().unwrap().clear();
    }
}

/// Removes `updated_after=…` from a URL, returning it.
fn strip_updated_after(url: &str) -> (String, Option<String>) {
    let Some((base, query)) = url.split_once('?') else {
        return (url.to_owned(), None);
    };
    let mut kept = Vec::new();
    let mut found = None;
    for pair in query.split('&') {
        match pair.strip_prefix("updated_after=") {
            Some(value) => found = Some(value.to_owned()),
            None => kept.push(pair),
        }
    }
    if kept.is_empty() {
        (base.to_owned(), found)
    } else {
        (format!("{base}?{}", kept.join("&")), found)
    }
}

impl HttpClient for FakeGitLab {
    fn get(
        &self,
        url: &str,
        headers: &[(&str, &str)],
        auth: Option<Auth<'_>>,
    ) -> Result<HttpResponse, HttpError> {
        assert!(url.contains("/api/v4/"), "REST API v4 only: {url}");
        assert!(
            headers
                .iter()
                .all(|(n, _)| !n.eq_ignore_ascii_case("authorization")),
            "the token goes through the HTTP client only"
        );
        for forbidden in ["/diffs", "/changes", "/raw", "/repository/files", "/blobs"] {
            assert!(!url.contains(forbidden), "never requests code: {url}");
        }
        self.tokens.lock().unwrap().push(match auth {
            Some(Auth::Bearer(token)) => token.expose().to_owned(),
            other => format!("{other:?}"),
        });
        let (route, after) = strip_updated_after(url);
        if let Some(after) = after {
            self.updated_after.lock().unwrap().push(after);
        }
        self.requests.lock().unwrap().push(route.clone());
        let mut routes = self.routes.lock().unwrap();
        match routes.get_mut(&route) {
            Some(queue) if queue.len() > 1 => queue.remove(0),
            Some(queue) => queue[0].clone(),
            None => {
                self.unknown.lock().unwrap().push(route);
                Ok(status(404, &[], json!({ "message": "404 Not Found" })))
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
    pub gitlab: FakeGitLab,
    pub waiter: FakeWaiter,
    pub source: EvidenceSourceId,
    pub options: SyncOptions,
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
        let source = add_connection(&mut store, &mut credentials, &instance(), "");
        store
            .add_source_repository(source, &key(PROJECT), now())
            .unwrap();
        let world = Self {
            store,
            credentials,
            gitlab: FakeGitLab::default(),
            waiter: FakeWaiter::default(),
            source,
            options: SyncOptions::default(),
        };
        serve_instance(&world.gitlab, BASE);
        world.gitlab.on(
            &format!("/projects/{}", PROJECT.replace('/', "%2F")),
            ok(project_json(BASE, PROJECT_ID, PROJECT)),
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

    pub fn uids(&self) -> Vec<String> {
        let mut uids: Vec<String> = self
            .evidence()
            .iter()
            .map(|e| e.revision.item().uid().as_str().to_owned())
            .collect();
        uids.sort();
        uids
    }

    pub fn sync(&mut self) -> GitLabSyncReport {
        self.sync_source(self.source, &instance())
    }

    pub fn sync_source(
        &mut self,
        source: EvidenceSourceId,
        instance: &GitLabInstance,
    ) -> GitLabSyncReport {
        let token = self
            .store
            .connection_secret(&self.credentials, source)
            .unwrap()
            .unwrap();
        let api = GitLabApi::new(
            &self.gitlab,
            instance,
            &token,
            &self.waiter,
            WaitPolicy::default(),
        );
        sync_gitlab(&mut self.store, &api, source, self.options).unwrap()
    }
}

/// `/user` and `/metadata` for an instance.
pub fn serve_instance(gitlab: &FakeGitLab, base: &str) {
    let root = root(base);
    gitlab.on(&format!("{root}/user"), ok(user(ME)));
    gitlab.on(
        &format!("{root}/metadata"),
        ok(
            json!({ "version": "19.5.8-ee", "revision": "abc", "enterprise": true,
                   "kas": { "enabled": false } }),
        ),
    );
}

pub fn project_json(base: &str, id: u64, path: &str) -> Value {
    json!({ "id": id, "path_with_namespace": path, "web_url": format!("{base}/{path}"),
            "default_branch": "main", "visibility": "private" })
}

/// Adds a connection to `instance`; `suffix` makes a second credential for the same
/// instance.
pub fn add_connection(
    store: &mut SqliteStore,
    credentials: &mut MemoryCredentialStore,
    instance: &GitLabInstance,
    suffix: &str,
) -> EvidenceSourceId {
    let name = CredentialName::new(
        CredentialProvider::GitLab,
        &format!("{}{suffix}", instance.key()),
    )
    .unwrap();
    let source = NewEvidenceSource::gitlab(
        instance,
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

/// A merge request as `GET /projects/:id/merge_requests` lists it, on the default
/// instance and project.
pub fn mr(id: u64, iid: u64, author: u64, updated: &str, reviewers: &[u64]) -> Value {
    mr_at(
        BASE, PROJECT_ID, PROJECT, id, iid, author, updated, reviewers,
    )
}

#[expect(clippy::too_many_arguments, reason = "test fixture")]
pub fn mr_at(
    base: &str,
    project_id: u64,
    path: &str,
    id: u64,
    iid: u64,
    author: u64,
    updated: &str,
    reviewers: &[u64],
) -> Value {
    json!({
        "id": id, "iid": iid, "project_id": project_id, "title": format!("MR {iid}"),
        "description": "Description written by the author.",
        "state": "opened", "draft": false, "work_in_progress": false,
        "created_at": days_ago(3), "updated_at": updated,
        "closed_at": null, "merged_at": null,
        "author": user(author),
        "assignees": [user(COLLEAGUE)],
        "reviewers": reviewers.iter().map(|r| user(*r)).collect::<Vec<_>>(),
        "source_branch": "feature", "target_branch": "main",
        "source_project_id": project_id, "target_project_id": project_id,
        "sha": "0123456789abcdef0123456789abcdef01234567",
        "web_url": format!("{base}/{path}/-/merge_requests/{iid}")
    })
}

pub fn mrs_path() -> String {
    mrs_path_for(PROJECT_ID)
}

pub fn mrs_path_for(project_id: u64) -> String {
    format!(
        "/projects/{project_id}/merge_requests?state=all&order_by=updated_at&sort=desc&per_page=100"
    )
}

/// `discussions`, `approvals` or `commits` of a merge request on the default project.
pub fn mr_path(iid: u64, what: &str) -> String {
    let query = if what == "approvals" {
        ""
    } else {
        "?per_page=100"
    };
    format!("/projects/{PROJECT_ID}/merge_requests/{iid}/{what}{query}")
}

/// Registers no discussions, approvals or commits for a merge request.
pub fn quiet_mr(gitlab: &FakeGitLab, iid: u64) {
    gitlab.on(&mr_path(iid, "discussions"), ok(json!([])));
    gitlab.on(&mr_path(iid, "approvals"), ok(json!({ "approved_by": [] })));
    gitlab.on(&mr_path(iid, "commits"), ok(json!([])));
}

pub fn note(id: u64, author: u64, body: &str, created: &str) -> Value {
    json!({ "id": id, "type": null, "body": body, "author": user(author),
            "created_at": created, "updated_at": created, "system": false,
            "noteable_type": "MergeRequest", "resolvable": false })
}

pub fn system(id: u64, author: u64, body: &str, created: &str) -> Value {
    json!({ "id": id, "type": null, "body": body, "author": user(author),
            "created_at": created, "updated_at": created, "system": true,
            "noteable_type": "MergeRequest" })
}

pub fn thread(id: &str, notes: Vec<Value>) -> Value {
    json!({ "id": id, "individual_note": false, "notes": notes })
}

pub fn single(id: &str, note: Value) -> Value {
    json!({ "id": id, "individual_note": true, "notes": [note] })
}

pub fn approved_by(entries: &[(u64, Option<&str>)]) -> Value {
    json!({
        "approved": !entries.is_empty(),
        "approved_by": entries.iter().map(|(id, at)| match at {
            Some(at) => json!({ "user": user(*id), "approved_at": at }),
            None => json!({ "user": user(*id) }),
        }).collect::<Vec<_>>()
    })
}
