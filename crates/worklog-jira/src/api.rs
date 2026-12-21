//! Jira Cloud REST API access: sign-in, rate limits and retries (ADR-0022).
//!
//! - Requests go one at a time to one API root. This module only sends `GET`s; the one
//!   `POST` is in `worklogs`.
//! - A 429 is waited out (`Retry-After`, else `X-RateLimit-Reset`, else one minute) within
//!   a budget; beyond it the request fails as rate limited.
//! - 5xx answers and dropped connections are retried with backoff.

use std::cell::Cell;
use std::fmt;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::de::DeserializeOwned;
use worklog_credentials::Secret;
use worklog_http::{Auth, HttpClient, HttpError, HttpResponse, WaitPolicy, Waiter, loggable_url};

use crate::error::JiraError;
use crate::site::{AccountEmail, JiraEndpoint, TokenKind};

/// Classic scope for the account and the configuration.
pub(crate) const SCOPE_USER: &str = "read:jira-user";
/// Classic scope for tickets.
pub(crate) const SCOPE_WORK: &str = "read:jira-work";
/// Classic scope for adding a worklog.
pub(crate) const SCOPE_WRITE: &str = "write:jira-work";

/// Waits for a rate limit before one request fails as rate limited.
const MAX_RATE_WAITS: u32 = 3;

/// Sends `GET`s with waits and retries. It knows nothing about signing in, so the one
/// request that must not carry a token uses it too.
pub(crate) struct Requester<'a> {
    http: &'a dyn HttpClient,
    waiter: &'a dyn Waiter,
    policy: WaitPolicy,
    waited: Cell<Duration>,
    requests: Cell<u64>,
}

enum Verdict {
    Done(HttpResponse),
    WaitAndRetry(Duration, Option<DateTime<Utc>>),
    Fail(JiraError),
}

impl<'a> Requester<'a> {
    pub(crate) fn new(
        http: &'a dyn HttpClient,
        waiter: &'a dyn Waiter,
        policy: WaitPolicy,
    ) -> Self {
        Self {
            http,
            waiter,
            policy,
            waited: Cell::new(Duration::ZERO),
            requests: Cell::new(0),
        }
    }

    /// How long a 429 asks to wait, and until when.
    fn rate_limit(&self, response: &HttpResponse) -> (Duration, Option<DateTime<Utc>>) {
        let reset = response
            .header("x-ratelimit-reset")
            .and_then(|text| DateTime::parse_from_rfc3339(text.trim()).ok())
            .map(|reset| reset.with_timezone(&Utc));
        let wait = response
            .header("retry-after")
            .and_then(|text| text.trim().parse().ok())
            .map(Duration::from_secs)
            .or_else(|| {
                let left = (reset? - self.waiter.now()).to_std().unwrap_or_default();
                Some(left + Duration::from_secs(1))
            })
            .unwrap_or(Duration::from_secs(60));
        let until = reset.or_else(|| {
            let wait = chrono::Duration::from_std(wait).ok()?;
            self.waiter.now().checked_add_signed(wait)
        });
        (wait, until)
    }

    fn judge(&self, response: HttpResponse) -> Verdict {
        let status = response.status();
        match status {
            200..=299 => Verdict::Done(response),
            400 => Verdict::Fail(JiraError::BadRequest),
            401 => Verdict::Fail(JiraError::Unauthorized),
            403 => Verdict::Fail(JiraError::Forbidden),
            404 | 410 => Verdict::Fail(JiraError::NotFound),
            429 => {
                let (wait, until) = self.rate_limit(&response);
                Verdict::WaitAndRetry(wait, until)
            }
            500..=599 => Verdict::Fail(JiraError::Server { status }),
            _ => Verdict::Fail(JiraError::UnexpectedStatus { status }),
        }
    }

    /// `GET url`, returning the successful response.
    pub(crate) fn get(&self, url: &str, auth: Option<Auth<'_>>) -> Result<HttpResponse, JiraError> {
        let headers = [("Accept", "application/json")];
        let mut server_failures = 0;
        let mut rate_waits = 0;
        loop {
            self.requests.set(self.requests.get() + 1);
            let may_retry = server_failures < self.policy.server_retries;
            let response = match self.http.get(url, &headers, auth) {
                Ok(response) => response,
                Err(HttpError::Timeout | HttpError::Connection(_)) if may_retry => {
                    self.backoff(&mut server_failures);
                    continue;
                }
                Err(err) => return Err(err.into()),
            };
            let status = response.status();
            match self.judge(response) {
                Verdict::Done(response) => return Ok(response),
                Verdict::WaitAndRetry(wait, until) => {
                    self.wait_for_rate_limit(wait, until, &mut rate_waits)?;
                }
                Verdict::Fail(JiraError::Server { .. }) if may_retry => {
                    tracing::warn!(
                        url = loggable_url(url),
                        status,
                        "Jira server error; retrying"
                    );
                    self.backoff(&mut server_failures);
                }
                Verdict::Fail(err) => {
                    tracing::info!(
                        url = loggable_url(url),
                        status,
                        code = err.code(),
                        "Jira request failed"
                    );
                    return Err(err);
                }
            }
        }
    }

    /// Waits until the rate limit resets, or fails when that takes longer than the policy
    /// allows. `waits` counts the waits of one request.
    fn wait_for_rate_limit(
        &self,
        wait: Duration,
        until: Option<DateTime<Utc>>,
        waits: &mut u32,
    ) -> Result<(), JiraError> {
        let total = self.waited.get().saturating_add(wait);
        if *waits == MAX_RATE_WAITS
            || wait > self.policy.max_single_wait
            || total > self.policy.max_total_wait
        {
            return Err(JiraError::RateLimited { until });
        }
        *waits += 1;
        tracing::info!(seconds = wait.as_secs(), "waiting for the Jira rate limit");
        self.waited.set(total);
        self.waiter.wait(wait);
        Ok(())
    }

    fn backoff(&self, failures: &mut u32) {
        let wait = self.policy.first_backoff * 2_u32.saturating_pow(*failures);
        *failures += 1;
        self.waiter.wait(wait);
    }
}

/// A Jira API client bound to one site, account and token.
pub struct JiraApi<'a> {
    requester: Requester<'a>,
    endpoint: &'a JiraEndpoint,
    email: &'a AccountEmail,
    token: &'a Secret,
    signed_in: Cell<bool>,
}

impl fmt::Debug for JiraApi<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JiraApi")
            .field("kind", &self.endpoint.kind())
            .field("requests", &self.requests())
            .finish_non_exhaustive()
    }
}

impl<'a> JiraApi<'a> {
    /// A client for `token`, which belongs to the account with `email`.
    #[must_use]
    pub fn new(
        http: &'a dyn HttpClient,
        endpoint: &'a JiraEndpoint,
        email: &'a AccountEmail,
        token: &'a Secret,
        waiter: &'a dyn Waiter,
        policy: WaitPolicy,
    ) -> Self {
        Self {
            requester: Requester::new(http, waiter, policy),
            endpoint,
            email,
            token,
            signed_in: Cell::new(false),
        }
    }

    /// Requests sent so far.
    #[must_use]
    pub fn requests(&self) -> u64 {
        self.requester.requests.get()
    }

    /// The kind of token this client uses.
    #[must_use]
    pub fn token_kind(&self) -> TokenKind {
        self.endpoint.kind()
    }

    /// Whether Jira has accepted the token on this client.
    pub(crate) fn is_signed_in(&self) -> bool {
        self.signed_in.get()
    }

    pub(crate) fn set_signed_in(&self) {
        self.signed_in.set(true);
    }

    /// The address of `path` (`/rest/api/3/…`).
    pub(crate) fn url(&self, path: &str) -> String {
        format!("{}{path}", self.endpoint.base())
    }

    pub(crate) fn auth(&self) -> Auth<'_> {
        Auth::Basic {
            user: self.email.as_str(),
            token: self.token,
        }
    }

    /// Waits out a 429 that answered a request sent outside [`Requester::get`].
    pub(crate) fn wait_out(
        &self,
        response: &HttpResponse,
        waits: &mut u32,
    ) -> Result<(), JiraError> {
        let (wait, until) = self.requester.rate_limit(response);
        self.requester.wait_for_rate_limit(wait, until, waits)
    }

    /// `GET` a JSON value from `path` (`/rest/api/3/…`). `scope` is the classic scope the
    /// request needs.
    ///
    /// A 401 for a token with scopes that Jira has just accepted is about this request, so
    /// it is reported as the missing scope.
    pub(crate) fn get_json<T: DeserializeOwned>(
        &self,
        path: &str,
        scope: &'static str,
    ) -> Result<T, JiraError> {
        let response = match self.requester.get(&self.url(path), Some(self.auth())) {
            Err(JiraError::Unauthorized)
                if self.is_signed_in() && self.token_kind() == TokenKind::Scoped =>
            {
                return Err(JiraError::MissingScope { scope });
            }
            result => result?,
        };
        parse(&response, "unexpected JSON")
    }
}

/// The body as JSON; `what` describes it when it is not.
pub(crate) fn parse<T: DeserializeOwned>(
    response: &HttpResponse,
    what: &'static str,
) -> Result<T, JiraError> {
    serde_json::from_str(response.body()).map_err(|_| JiraError::Malformed { what })
}

/// `text` as one query value.
pub(crate) fn encode_query(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 2);
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}
