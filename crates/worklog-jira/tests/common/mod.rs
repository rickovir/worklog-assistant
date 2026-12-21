//! A scripted Jira for deterministic tests: no network, no sleeping.
#![allow(dead_code, reason = "each test binary uses a different part")]

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use chrono::{DateTime, TimeZone, Utc};
use serde_json::{Value, json};
use worklog_credentials::Secret;
use worklog_http::{Auth, HttpClient, HttpError, HttpResponse, WriteClient};
use worklog_jira::{AccountEmail, CloudId, JiraApi, JiraEndpoint, JiraSite, WaitPolicy, Waiter};

pub const TOKEN: &str = "ATATT_TestTokenMustNeverLeak_0123456789";
pub const EMAIL: &str = "me@corp.example";
pub const SITE: &str = "https://demo.atlassian.net";
pub const CLOUD_ID: &str = "11223344-a1b2-3b33-c444-def123456789";
pub const QUERY: &str = "project = DEMO";
pub const MYSELF: &str = "/rest/api/3/myself";
pub const CONFIGURATION: &str = "/rest/api/3/configuration";

pub fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 19, 12, 0, 0).unwrap()
}

pub fn site() -> JiraSite {
    JiraSite::parse(SITE).unwrap()
}

pub fn classic() -> JiraEndpoint {
    JiraEndpoint::classic(&site())
}

pub fn scoped() -> JiraEndpoint {
    JiraEndpoint::scoped(&CloudId::parse(CLOUD_ID).unwrap())
}

pub fn ok(body: Value) -> HttpResponse {
    HttpResponse::new(200, Vec::new(), body.to_string())
}

pub fn status(code: u16, headers: &[(&str, &str)]) -> HttpResponse {
    HttpResponse::new(
        code,
        headers
            .iter()
            .map(|(n, v)| ((*n).to_owned(), (*v).to_owned()))
            .collect(),
        json!({ "errorMessages": ["SECRET_RESPONSE_TEXT"], "errors": {} }).to_string(),
    )
}

pub fn myself() -> HttpResponse {
    ok(
        json!({ "accountId": "5b10a2844c20165700ede21g", "displayName": "Mia",
               "emailAddress": EMAIL, "active": true }),
    )
}

pub fn issue(key: &str) -> Value {
    json!({
        "id": "10002", "key": key,
        "fields": {
            "summary": format!("Summary of {key}"),
            "status": { "name": "In Progress", "statusCategory": { "key": "indeterminate" } },
            "issuetype": { "name": "Task", "subtask": false },
            "parent": { "key": "DEMO-1", "fields": { "summary": "The epic" } }
        }
    })
}

/// Issues `DEMO-<from>` up to, not including, `DEMO-<to>`.
pub fn issues(from: usize, to: usize) -> Vec<Value> {
    (from..to).map(|n| issue(&format!("DEMO-{n}"))).collect()
}

pub fn page(issues: &[Value], next: Option<&str>) -> HttpResponse {
    let mut body = json!({ "issues": issues, "isLast": next.is_none() });
    if let Some(next) = next {
        body["nextPageToken"] = json!(next);
    }
    ok(body)
}

/// The search request for [`QUERY`].
pub fn search(max: usize, token: Option<&str>) -> String {
    let token = token.map_or_else(String::new, |t| format!("&nextPageToken={t}"));
    format!(
        "/rest/api/3/search/jql?jql=project%20%3D%20DEMO\
         &fields=summary,status,issuetype,parent&maxResults={max}{token}"
    )
}

pub fn issue_path(key: &str) -> String {
    format!("/rest/api/3/issue/{key}?fields=summary,status,issuetype,parent")
}

/// Answers by path under one API root. Each route holds a queue of answers; the last one
/// repeats. Unknown routes answer 404.
#[derive(Debug)]
pub struct FakeJira {
    base: String,
    routes: Mutex<HashMap<String, Vec<Result<HttpResponse, HttpError>>>>,
    pub requests: Mutex<Vec<String>>,
    /// Whether each request carried a token.
    pub signed: Mutex<Vec<bool>>,
}

impl FakeJira {
    pub fn at(base: &str) -> Self {
        Self {
            base: base.to_owned(),
            routes: Mutex::default(),
            requests: Mutex::default(),
            signed: Mutex::default(),
        }
    }

    /// With a working `myself`.
    pub fn new(endpoint: &JiraEndpoint) -> Self {
        let jira = Self::at(endpoint.base());
        jira.on(MYSELF, myself());
        jira
    }

    pub fn on(&self, path: &str, response: HttpResponse) -> &Self {
        self.push(path, Ok(response))
    }

    pub fn fail(&self, path: &str, error: HttpError) -> &Self {
        self.push(path, Err(error))
    }

    fn push(&self, path: &str, answer: Result<HttpResponse, HttpError>) -> &Self {
        let mut routes = self.routes.lock().unwrap();
        routes.entry(path.to_owned()).or_default().push(answer);
        drop(routes);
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

    pub fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }
}

impl HttpClient for FakeJira {
    fn get(
        &self,
        url: &str,
        headers: &[(&str, &str)],
        auth: Option<Auth<'_>>,
    ) -> Result<HttpResponse, HttpError> {
        let path = url.strip_prefix(&self.base).expect("only the API root");
        assert!(path.starts_with('/'), "{url}");
        assert_eq!(headers, [("Accept", "application/json")]);
        match auth {
            None => {}
            Some(Auth::Basic { user, token }) => {
                assert_eq!((user, token.expose()), (EMAIL, TOKEN));
            }
            Some(other) => panic!("Jira uses Basic authentication, not {other:?}"),
        }
        self.signed.lock().unwrap().push(auth.is_some());
        self.requests.lock().unwrap().push(path.to_owned());
        match self.routes.lock().unwrap().get_mut(path) {
            Some(queue) if queue.len() > 1 => queue.remove(0),
            Some(queue) => queue[0].clone(),
            None => Ok(status(404, &[])),
        }
    }
}

/// Answers each write with the next of `answers` and keeps what was sent. A write beyond
/// them panics, so a second one never goes unnoticed.
#[derive(Debug)]
pub struct FakeWriter {
    base: String,
    answers: Mutex<Vec<Result<HttpResponse, HttpError>>>,
    /// Path and body of each `POST`; `DELETE` and path, with no body, of each `DELETE`.
    pub sent: Mutex<Vec<(String, Value)>>,
}

impl FakeWriter {
    pub fn new(
        endpoint: &JiraEndpoint,
        answers: impl IntoIterator<Item = Result<HttpResponse, HttpError>>,
    ) -> Self {
        Self {
            base: endpoint.base().to_owned(),
            answers: Mutex::new(answers.into_iter().collect()),
            sent: Mutex::default(),
        }
    }

    pub fn count(&self) -> usize {
        self.sent.lock().unwrap().len()
    }

    /// The path of `url`, for a request that is signed in.
    fn path(&self, url: &str, auth: Auth<'_>) -> String {
        match auth {
            Auth::Basic { user, token } => assert_eq!((user, token.expose()), (EMAIL, TOKEN)),
            other => panic!("Jira uses Basic authentication, not {other:?}"),
        }
        let path = url.strip_prefix(&self.base).expect("only the API root");
        path.to_owned()
    }

    fn answer(&self, path: String, body: Value) -> Result<HttpResponse, HttpError> {
        self.sent.lock().unwrap().push((path, body));
        self.answers.lock().unwrap().remove(0)
    }
}

impl WriteClient for FakeWriter {
    fn post_json(
        &self,
        url: &str,
        _: &[(&str, &str)],
        auth: Auth<'_>,
        body: &str,
    ) -> Result<HttpResponse, HttpError> {
        let path = self.path(url, auth);
        self.answer(path, serde_json::from_str(body).unwrap())
    }

    fn delete(
        &self,
        url: &str,
        _: &[(&str, &str)],
        auth: Auth<'_>,
    ) -> Result<HttpResponse, HttpError> {
        self.answer(format!("DELETE {}", self.path(url, auth)), Value::Null)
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
            waits: RefCell::default(),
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

/// Runs `f` with a client for `endpoint`; returns its result and the waits in seconds.
pub fn with_api<T>(
    jira: &FakeJira,
    endpoint: &JiraEndpoint,
    f: impl FnOnce(&JiraApi<'_>) -> T,
) -> (T, Vec<u64>) {
    let waiter = FakeWaiter::default();
    let email = AccountEmail::parse(EMAIL).unwrap();
    let token = Secret::new(TOKEN.to_owned()).unwrap();
    let api = JiraApi::new(
        jira,
        endpoint,
        &email,
        &token,
        &waiter,
        WaitPolicy::default(),
    );
    let result = f(&api);
    let waits = waiter
        .waits
        .borrow()
        .iter()
        .map(Duration::as_secs)
        .collect();
    (result, waits)
}
