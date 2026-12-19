//! GitLab REST API (v4) access: authentication, rate limits, retries and pagination
//! (ADR-0009 § Provider behaviour, ADR-0016).
//!
//! - Requests go one at a time, `GET` only, to `<base URL>/api/v4/…` of the connection's
//!   instance. Nothing ever defaults to gitlab.com.
//! - `Retry-After` and an exhausted `RateLimit-Remaining` (wait until `RateLimit-Reset`)
//!   are waited out on a 429, within a budget; beyond it the request fails as rate
//!   limited.
//! - 5xx answers and dropped connections are retried three times with backoff.
//! - A 403 `insufficient_scope` names the missing `read_api` scope. It is an error, never
//!   an empty result.
//! - Pagination follows `X-Next-Page` (offset pagination), building the next URL from the
//!   first one, so a misconfigured external URL on the server cannot send requests
//!   elsewhere. A `Link: rel="next"` is followed only when it stays under the API root.

use std::cell::Cell;
use std::fmt;
use std::time::Duration;

use chrono::{DateTime, TimeZone, Utc};
use serde::de::DeserializeOwned;
use worklog_credentials::Secret;
use worklog_evidence::{GitLabInstance, RemoteRepositoryKey};
use worklog_http::{Auth, HttpClient, HttpError, HttpResponse, WaitPolicy, Waiter, loggable_url};

use crate::error::GitLabError;

/// One page of a listing.
#[derive(Debug)]
pub struct Page<T> {
    /// Items on the page.
    pub items: Vec<T>,
    /// The next page, when there is one.
    pub next: Option<String>,
}

/// A whole listing.
#[derive(Debug)]
pub struct Listing<T> {
    /// Items, in the order GitLab returned them.
    pub items: Vec<T>,
    /// `false` when the page limit cut it off. Stopping through `keep_going` is complete:
    /// the caller has what it asked for.
    pub complete: bool,
}

/// A GitLab API client bound to one instance and one token.
pub struct GitLabApi<'a> {
    http: &'a dyn HttpClient,
    root: String,
    instance: GitLabInstance,
    token: &'a Secret,
    waiter: &'a dyn Waiter,
    policy: WaitPolicy,
    waited: Cell<Duration>,
    requests: Cell<u64>,
    remaining: Cell<Option<u64>>,
}

impl fmt::Debug for GitLabApi<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GitLabApi")
            .field("instance", &self.instance.key())
            .field("requests", &self.requests.get())
            .field("remaining", &self.remaining.get())
            .finish_non_exhaustive()
    }
}

fn header_u64(response: &HttpResponse, name: &str) -> Option<u64> {
    response.header(name).and_then(|v| v.trim().parse().ok())
}

/// GitLab's `error` field, read only to classify the error. Never stored or logged.
fn error_field(response: &HttpResponse) -> String {
    serde_json::from_str::<serde_json::Value>(response.body())
        .ok()
        .and_then(|v| {
            v.get("error")
                .and_then(|m| m.as_str())
                .map(str::to_lowercase)
        })
        .unwrap_or_default()
}

enum Verdict {
    Done(HttpResponse),
    WaitAndRetry(Duration),
    Fail(GitLabError),
}

impl<'a> GitLabApi<'a> {
    /// A client for `instance` and `token`.
    #[must_use]
    pub fn new(
        http: &'a dyn HttpClient,
        instance: &GitLabInstance,
        token: &'a Secret,
        waiter: &'a dyn Waiter,
        policy: WaitPolicy,
    ) -> Self {
        Self {
            http,
            root: format!("{}/api/v4", instance.base_url()),
            instance: instance.clone(),
            token,
            waiter,
            policy,
            waited: Cell::new(Duration::ZERO),
            requests: Cell::new(0),
            remaining: Cell::new(None),
        }
    }

    /// The instance.
    #[must_use]
    pub fn instance(&self) -> &GitLabInstance {
        &self.instance
    }

    /// `<base URL>/api/v4`.
    #[must_use]
    pub fn root(&self) -> &str {
        &self.root
    }

    /// Requests sent so far.
    #[must_use]
    pub fn requests(&self) -> u64 {
        self.requests.get()
    }

    /// The rate limit left after the last response, when GitLab said.
    #[must_use]
    pub fn rate_limit_remaining(&self) -> Option<u64> {
        self.remaining.get()
    }

    /// The current time of the client's clock.
    #[must_use]
    pub fn now(&self) -> DateTime<Utc> {
        self.waiter.now()
    }

    fn url(&self, path_or_url: &str) -> String {
        if path_or_url.starts_with("https://") {
            path_or_url.to_owned()
        } else {
            format!("{}{path_or_url}", self.root)
        }
    }

    fn under_root(&self, url: &str) -> bool {
        url.strip_prefix(&self.root)
            .is_some_and(|rest| rest.starts_with('/'))
    }

    fn reset(response: &HttpResponse) -> Option<DateTime<Utc>> {
        header_u64(response, "ratelimit-reset")
            .and_then(|reset| i64::try_from(reset).ok())
            .and_then(|reset| Utc.timestamp_opt(reset, 0).single())
    }

    fn rate_limit_wait(&self, response: &HttpResponse) -> Duration {
        if let Some(seconds) = header_u64(response, "retry-after") {
            return Duration::from_secs(seconds);
        }
        Self::reset(response).map_or(Duration::from_secs(60), |reset| {
            (reset - self.waiter.now())
                .to_std()
                .unwrap_or(Duration::ZERO)
                + Duration::from_secs(1)
        })
    }

    fn judge(&self, response: HttpResponse) -> Verdict {
        let status = response.status();
        if let Some(remaining) = header_u64(&response, "ratelimit-remaining") {
            self.remaining.set(Some(remaining));
        }
        match status {
            200..=299 => Verdict::Done(response),
            401 => Verdict::Fail(GitLabError::Unauthorized),
            403 if error_field(&response) == "insufficient_scope"
                || response
                    .header("www-authenticate")
                    .is_some_and(|h| h.contains("insufficient_scope")) =>
            {
                Verdict::Fail(GitLabError::InsufficientScope)
            }
            403 => Verdict::Fail(GitLabError::Forbidden),
            404 | 410 => Verdict::Fail(GitLabError::NotFound),
            429 => {
                let wait = self.rate_limit_wait(&response);
                let total = self.waited.get() + wait;
                if wait > self.policy.max_single_wait || total > self.policy.max_total_wait {
                    let until = Self::reset(&response).or_else(|| {
                        chrono::Duration::from_std(wait)
                            .ok()
                            .map(|w| self.waiter.now() + w)
                    });
                    return Verdict::Fail(GitLabError::RateLimited { until });
                }
                Verdict::WaitAndRetry(wait)
            }
            500..=599 => Verdict::Fail(GitLabError::Server { status }),
            _ => Verdict::Fail(GitLabError::UnexpectedStatus { status }),
        }
    }

    /// `GET` with rate-limit waits and retries. Returns the successful response.
    ///
    /// # Errors
    /// [`GitLabError`] for every non-2xx outcome after waits and retries.
    pub fn get(&self, path_or_url: &str) -> Result<HttpResponse, GitLabError> {
        let url = self.url(path_or_url);
        if !self.under_root(&url) {
            return Err(GitLabError::Http(HttpError::NotHttps));
        }
        let headers = [("Accept", "application/json")];
        let mut server_failures = 0;
        let mut rate_waits = 0;
        loop {
            self.requests.set(self.requests.get() + 1);
            let result = self
                .http
                .get(&url, &headers, Some(Auth::Bearer(self.token)));
            let retry_server = |failures: u32| failures < self.policy.server_retries;
            let response = match result {
                Ok(response) => response,
                Err(err @ (HttpError::Timeout | HttpError::Connection(_))) => {
                    if retry_server(server_failures) {
                        self.backoff(&mut server_failures);
                        continue;
                    }
                    return Err(err.into());
                }
                Err(err) => return Err(err.into()),
            };
            let status = response.status();
            match self.judge(response) {
                Verdict::Done(response) => return Ok(response),
                Verdict::WaitAndRetry(wait) if rate_waits < 3 => {
                    rate_waits += 1;
                    tracing::info!(
                        url = loggable_url(&url),
                        seconds = wait.as_secs(),
                        "waiting for the GitLab rate limit"
                    );
                    self.waited.set(self.waited.get() + wait);
                    self.waiter.wait(wait);
                }
                Verdict::WaitAndRetry(_) => {
                    return Err(GitLabError::RateLimited { until: None });
                }
                Verdict::Fail(GitLabError::Server { .. }) if retry_server(server_failures) => {
                    tracing::warn!(
                        url = loggable_url(&url),
                        status,
                        "GitLab server error; retrying"
                    );
                    self.backoff(&mut server_failures);
                }
                Verdict::Fail(err) => {
                    tracing::info!(
                        url = loggable_url(&url),
                        status,
                        code = err.code(),
                        "GitLab request failed"
                    );
                    return Err(err);
                }
            }
        }
    }

    fn backoff(&self, failures: &mut u32) {
        let wait = self.policy.first_backoff * 2_u32.saturating_pow(*failures);
        *failures += 1;
        self.waiter.wait(wait);
    }

    /// `GET` a JSON value.
    ///
    /// # Errors
    /// As [`Self::get`], plus [`GitLabError::Malformed`] when the body does not parse.
    pub fn get_json<T: DeserializeOwned>(&self, path_or_url: &str) -> Result<T, GitLabError> {
        let response = self.get(path_or_url)?;
        serde_json::from_str(response.body()).map_err(|_| GitLabError::Malformed {
            what: "unexpected JSON",
        })
    }

    /// The URL of the page after `current`: `X-Next-Page` applied to the first URL, or a
    /// `Link: rel="next"` that stays under the API root.
    fn next(&self, first: &str, response: &HttpResponse) -> Result<Option<String>, GitLabError> {
        if let Some(next) = response.header("x-next-page").map(str::trim) {
            if next.is_empty() {
                return Ok(None);
            }
            let page: u32 = next.parse().map_err(|_| GitLabError::Malformed {
                what: "pagination header",
            })?;
            let separator = if first.contains('?') { '&' } else { '?' };
            return Ok(Some(format!("{first}{separator}page={page}")));
        }
        let Some(link) = response.header("link") else {
            return Ok(None);
        };
        for part in link.split(',') {
            let mut pieces = part.split(';');
            let target = pieces.next().unwrap_or_default().trim();
            if pieces.any(|p| p.trim() == "rel=\"next\"") {
                let url = target
                    .strip_prefix('<')
                    .and_then(|t| t.strip_suffix('>'))
                    .ok_or(GitLabError::Malformed {
                        what: "pagination link",
                    })?;
                if !self.under_root(url) {
                    return Err(GitLabError::Malformed {
                        what: "pagination link to another address",
                    });
                }
                return Ok(Some(url.to_owned()));
            }
        }
        Ok(None)
    }

    /// Every page of a listing, up to `max_pages`. `keep_going` sees each page's items
    /// and can stop the listing early (for listings sorted newest first).
    ///
    /// # Errors
    /// As [`Self::get_json`], and pagination headers that are malformed or leave the API.
    pub fn list<T: DeserializeOwned>(
        &self,
        first: &str,
        max_pages: usize,
        mut keep_going: impl FnMut(&[T]) -> bool,
    ) -> Result<Listing<T>, GitLabError> {
        let first = self.url(first);
        let mut items = Vec::new();
        let mut url = Some(first.clone());
        let mut pages = 0;
        while let Some(current) = url.take() {
            if pages == max_pages {
                return Ok(Listing {
                    items,
                    complete: false,
                });
            }
            pages += 1;
            let response = self.get(&current)?;
            let page: Vec<T> =
                serde_json::from_str(response.body()).map_err(|_| GitLabError::Malformed {
                    what: "unexpected JSON list",
                })?;
            let go_on = keep_going(&page);
            items.extend(page);
            if !go_on {
                return Ok(Listing {
                    items,
                    complete: true,
                });
            }
            url = self.next(&first, &response)?;
        }
        Ok(Listing {
            items,
            complete: true,
        })
    }
}

/// `group/sub/project` as one path segment (`group%2Fsub%2Fproject`), as GitLab expects
/// for `:id`.
#[must_use]
pub fn encode_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len() + 8);
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// A project's path for `:id`, from its key: the part after the instance's own path
/// (`gitlab/acme/app` on `https://example.com/gitlab` is `acme/app`), encoded as one
/// segment. `None` when the key is not under the instance.
#[must_use]
pub fn project_id_path(instance: &GitLabInstance, key: &RemoteRepositoryKey) -> Option<String> {
    project_path(instance, key).map(encode_path)
}

/// A project's path on its instance (`acme/app`), as people write it. `None` when the
/// key is not under the instance.
#[must_use]
pub fn project_path<'k>(
    instance: &GitLabInstance,
    key: &'k RemoteRepositoryKey,
) -> Option<&'k str> {
    if key.authority() != instance.key() {
        return None;
    }
    let prefix = instance
        .base_url()
        .strip_prefix("https://")
        .and_then(|rest| rest.split_once('/'))
        .map(|(_, path)| path.to_ascii_lowercase());
    let path = match &prefix {
        Some(prefix) => key
            .path()
            .strip_prefix(prefix.as_str())?
            .strip_prefix('/')?,
        None => key.path(),
    };
    (!path.is_empty()).then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug)]
    struct Never;
    impl HttpClient for Never {
        fn get(
            &self,
            _: &str,
            _: &[(&str, &str)],
            _: Option<Auth<'_>>,
        ) -> Result<HttpResponse, HttpError> {
            unreachable!()
        }
    }

    #[test]
    fn pagination_stays_under_the_api_root() {
        let instance =
            GitLabInstance::from_base_url("https://scm.example.com:8443/gitlab").unwrap();
        let token = Secret::new("glpat-x".to_owned()).unwrap();
        let api = GitLabApi::new(
            &Never,
            &instance,
            &token,
            &worklog_http::SystemWaiter,
            WaitPolicy::default(),
        );
        let first =
            "https://scm.example.com:8443/gitlab/api/v4/projects/1/merge_requests?per_page=100";
        let with = |name: &str, value: &str| {
            HttpResponse::new(
                200,
                vec![(name.to_owned(), value.to_owned())],
                "[]".to_owned(),
            )
        };
        assert_eq!(
            api.next(first, &with("X-Next-Page", "2"))
                .unwrap()
                .as_deref(),
            Some(&*format!("{first}&page=2"))
        );
        assert_eq!(api.next(first, &with("X-Next-Page", "")).unwrap(), None);
        let inside =
            "<https://scm.example.com:8443/gitlab/api/v4/projects/1/x?page=2>; rel=\"next\"";
        assert!(api.next(first, &with("Link", inside)).unwrap().is_some());
        for outside in [
            "<https://scm.example.com/gitlab/api/v4/projects/1/x?page=2>; rel=\"next\"",
            "<https://evil.example/api/v4/x>; rel=\"next\"",
            "<https://scm.example.com:8443/gitlab/api/v4evil/x>; rel=\"next\"",
        ] {
            assert!(
                api.next(first, &with("Link", outside)).is_err(),
                "{outside}"
            );
        }
        assert!(api.get("https://evil.example/api/v4/user").is_err());
    }

    #[test]
    fn project_paths_drop_the_instance_path() {
        let key = |url: &str| RemoteRepositoryKey::from_remote_url(url).unwrap();
        let prefixed =
            GitLabInstance::from_base_url("https://scm.example.com:8443/GitLab/").unwrap();
        assert_eq!(
            project_id_path(
                &prefixed,
                &key("https://scm.example.com:8443/gitlab/acme/sub/app")
            )
            .as_deref(),
            Some("acme%2Fsub%2Fapp")
        );
        assert_eq!(
            project_id_path(&prefixed, &key("https://scm.example.com:8443/acme/app")),
            None
        );
        assert_eq!(
            project_id_path(&prefixed, &key("https://scm.example.com/gitlab/acme/app")),
            None
        );
        let plain = GitLabInstance::from_base_url("https://scm.example.com").unwrap();
        assert_eq!(
            project_id_path(&plain, &key("https://scm.example.com/acme/app.git")).as_deref(),
            Some("acme%2Fapp")
        );
    }

    #[test]
    fn project_paths_are_one_segment() {
        assert_eq!(
            encode_path("group/sub/my.project"),
            "group%2Fsub%2Fmy.project"
        );
        assert_eq!(encode_path("a b?c"), "a%20b%3Fc");
    }
}
