//! GitHub REST API access: authentication, rate limits, retries and pagination
//! (ADR-0009 § Provider behaviour, ADR-0015).
//!
//! - Requests go one at a time, `GET` only, to `https://api.github.com`.
//! - `Retry-After`, an exhausted `X-RateLimit-Remaining` (wait until
//!   `X-RateLimit-Reset`) and secondary limits (429, or 403 saying so: one minute) are
//!   waited out, within a budget; beyond it the request fails as rate limited.
//! - 5xx answers and dropped connections are retried three times with backoff.
//! - A missing permission (403 with `X-Accepted-GitHub-Permissions`) names the
//!   permission. It is an error, never an empty result.
//! - Pagination follows `Link: rel="next"`, only to `https://api.github.com/`, up to a
//!   page limit; a listing cut off by that limit says so.

use std::cell::Cell;
use std::fmt;
use std::time::Duration;

use chrono::{DateTime, TimeZone, Utc};
use serde::de::DeserializeOwned;
use worklog_credentials::Secret;
use worklog_http::{HttpClient, HttpError, HttpResponse, loggable_url};

use crate::error::{GitHubError, describe_permissions};

/// The REST API root. GitHub.com only (ADR-0008).
pub const API_BASE: &str = "https://api.github.com";
/// REST API version requested.
pub const API_VERSION: &str = "2022-11-28";

/// Time and waiting, so tests never sleep.
pub trait Waiter: fmt::Debug {
    /// Now.
    fn now(&self) -> DateTime<Utc>;
    /// Blocks for `duration`.
    fn wait(&self, duration: Duration);
}

/// The real clock and `thread::sleep`.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemWaiter;

impl Waiter for SystemWaiter {
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }

    fn wait(&self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

/// How long the client is willing to wait.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WaitPolicy {
    /// Longest single wait for a rate limit; a longer one fails as rate limited.
    pub max_single_wait: Duration,
    /// Total rate-limit waiting allowed for one client (one sync).
    pub max_total_wait: Duration,
    /// Retries after a 5xx or a dropped connection.
    pub server_retries: u32,
    /// First backoff after a 5xx; doubled each time.
    pub first_backoff: Duration,
}

impl Default for WaitPolicy {
    fn default() -> Self {
        Self {
            max_single_wait: Duration::from_secs(60),
            max_total_wait: Duration::from_secs(180),
            server_retries: 3,
            first_backoff: Duration::from_secs(1),
        }
    }
}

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
    /// Items, in the order GitHub returned them.
    pub items: Vec<T>,
    /// `false` when the page limit cut it off. Stopping through `keep_going` is complete:
    /// the caller has what it asked for.
    pub complete: bool,
}

/// A GitHub API client bound to one token.
pub struct GitHubApi<'a> {
    http: &'a dyn HttpClient,
    token: &'a Secret,
    waiter: &'a dyn Waiter,
    policy: WaitPolicy,
    waited: Cell<Duration>,
    requests: Cell<u64>,
    remaining: Cell<Option<u64>>,
}

impl fmt::Debug for GitHubApi<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GitHubApi")
            .field("requests", &self.requests.get())
            .field("remaining", &self.remaining.get())
            .finish_non_exhaustive()
    }
}

fn header_u64(response: &HttpResponse, name: &str) -> Option<u64> {
    response.header(name).and_then(|v| v.trim().parse().ok())
}

/// GitHub's error message, read only to classify the error. Never stored or logged.
fn message(response: &HttpResponse) -> String {
    serde_json::from_str::<serde_json::Value>(response.body())
        .ok()
        .and_then(|v| {
            v.get("message")
                .and_then(|m| m.as_str())
                .map(str::to_lowercase)
        })
        .unwrap_or_default()
}

/// The `rel="next"` target of a `Link` header.
fn next_link(response: &HttpResponse) -> Result<Option<String>, GitHubError> {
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
                .ok_or(GitHubError::Malformed {
                    what: "pagination link",
                })?;
            if !url.starts_with(&format!("{API_BASE}/")) {
                return Err(GitHubError::Malformed {
                    what: "pagination link to another host",
                });
            }
            return Ok(Some(url.to_owned()));
        }
    }
    Ok(None)
}

enum Verdict {
    Done(HttpResponse),
    WaitAndRetry(Duration),
    Fail(GitHubError),
}

impl<'a> GitHubApi<'a> {
    /// A client for `token`.
    #[must_use]
    pub fn new(
        http: &'a dyn HttpClient,
        token: &'a Secret,
        waiter: &'a dyn Waiter,
        policy: WaitPolicy,
    ) -> Self {
        Self {
            http,
            token,
            waiter,
            policy,
            waited: Cell::new(Duration::ZERO),
            requests: Cell::new(0),
            remaining: Cell::new(None),
        }
    }

    /// Requests sent so far.
    #[must_use]
    pub fn requests(&self) -> u64 {
        self.requests.get()
    }

    /// The core rate limit left after the last response, when GitHub said.
    #[must_use]
    pub fn rate_limit_remaining(&self) -> Option<u64> {
        self.remaining.get()
    }

    /// The current time of the client's clock.
    #[must_use]
    pub fn now(&self) -> DateTime<Utc> {
        self.waiter.now()
    }

    fn url(path_or_url: &str) -> String {
        if path_or_url.starts_with("https://") {
            path_or_url.to_owned()
        } else {
            format!("{API_BASE}{path_or_url}")
        }
    }

    fn rate_limit_wait(&self, response: &HttpResponse) -> Option<Duration> {
        if let Some(seconds) = header_u64(response, "retry-after") {
            return Some(Duration::from_secs(seconds));
        }
        if response.header("x-ratelimit-remaining").map(str::trim) == Some("0") {
            let reset = header_u64(response, "x-ratelimit-reset")
                .and_then(|reset| i64::try_from(reset).ok())
                .and_then(|reset| Utc.timestamp_opt(reset, 0).single());
            let wait = reset.map_or(Duration::from_secs(60), |reset| {
                (reset - self.waiter.now())
                    .to_std()
                    .unwrap_or(Duration::ZERO)
                    + Duration::from_secs(1)
            });
            return Some(wait);
        }
        if response.status() == 429 || message(response).contains("secondary rate limit") {
            return Some(Duration::from_secs(60));
        }
        None
    }

    fn reset_time(&self, response: &HttpResponse, wait: Duration) -> Option<DateTime<Utc>> {
        header_u64(response, "x-ratelimit-reset")
            .and_then(|reset| i64::try_from(reset).ok())
            .and_then(|reset| Utc.timestamp_opt(reset, 0).single())
            .or_else(|| {
                chrono::Duration::from_std(wait)
                    .ok()
                    .map(|w| self.waiter.now() + w)
            })
    }

    fn judge(&self, response: HttpResponse) -> Verdict {
        let status = response.status();
        if let Some(remaining) = header_u64(&response, "x-ratelimit-remaining")
            && response
                .header("x-ratelimit-resource")
                .is_none_or(|r| r == "core")
        {
            self.remaining.set(Some(remaining));
        }
        match status {
            200..=299 => Verdict::Done(response),
            401 => Verdict::Fail(GitHubError::Unauthorized),
            403 | 429 => {
                if let Some(wait) = self.rate_limit_wait(&response) {
                    let total = self.waited.get() + wait;
                    if wait > self.policy.max_single_wait || total > self.policy.max_total_wait {
                        return Verdict::Fail(GitHubError::RateLimited {
                            until: self.reset_time(&response, wait),
                        });
                    }
                    return Verdict::WaitAndRetry(wait);
                }
                if response
                    .header("x-github-sso")
                    .is_some_and(|sso| sso.trim_start().starts_with("required"))
                {
                    return Verdict::Fail(GitHubError::SsoRequired);
                }
                let accepted = response.header("x-accepted-github-permissions");
                if accepted.is_some() || message(&response).contains("not accessible by") {
                    return Verdict::Fail(GitHubError::MissingPermission {
                        needed: describe_permissions(accepted.unwrap_or_default()),
                    });
                }
                Verdict::Fail(GitHubError::Forbidden)
            }
            404 | 410 => Verdict::Fail(GitHubError::NotFound),
            500..=599 => Verdict::Fail(GitHubError::Server { status }),
            _ => Verdict::Fail(GitHubError::UnexpectedStatus { status }),
        }
    }

    /// `GET` with rate-limit waits and retries. Returns the successful response.
    ///
    /// # Errors
    /// [`GitHubError`] for every non-2xx outcome after waits and retries.
    pub fn get(&self, path_or_url: &str) -> Result<HttpResponse, GitHubError> {
        let url = Self::url(path_or_url);
        if !url.starts_with(&format!("{API_BASE}/")) {
            return Err(GitHubError::Http(HttpError::NotHttps));
        }
        let headers = [
            ("Accept", "application/vnd.github+json"),
            ("X-GitHub-Api-Version", API_VERSION),
        ];
        let mut server_failures = 0;
        let mut rate_waits = 0;
        loop {
            self.requests.set(self.requests.get() + 1);
            let result = self.http.get(&url, &headers, Some(self.token));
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
                        "waiting for the GitHub rate limit"
                    );
                    self.waited.set(self.waited.get() + wait);
                    self.waiter.wait(wait);
                }
                Verdict::WaitAndRetry(_) => {
                    return Err(GitHubError::RateLimited { until: None });
                }
                Verdict::Fail(GitHubError::Server { .. }) if retry_server(server_failures) => {
                    tracing::warn!(
                        url = loggable_url(&url),
                        status,
                        "GitHub server error; retrying"
                    );
                    self.backoff(&mut server_failures);
                }
                Verdict::Fail(err) => {
                    tracing::info!(
                        url = loggable_url(&url),
                        status,
                        code = err.code(),
                        "GitHub request failed"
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
    /// As [`Self::get`], plus [`GitHubError::Malformed`] when the body does not parse.
    pub fn get_json<T: DeserializeOwned>(&self, path_or_url: &str) -> Result<T, GitHubError> {
        let response = self.get(path_or_url)?;
        serde_json::from_str(response.body()).map_err(|_| GitHubError::Malformed {
            what: "unexpected JSON",
        })
    }

    /// One page of a JSON array listing.
    ///
    /// # Errors
    /// As [`Self::get_json`], and a `Link` header that is malformed or leaves GitHub.
    pub fn page<T: DeserializeOwned>(&self, path_or_url: &str) -> Result<Page<T>, GitHubError> {
        let response = self.get(path_or_url)?;
        let items = serde_json::from_str(response.body()).map_err(|_| GitHubError::Malformed {
            what: "unexpected JSON list",
        })?;
        Ok(Page {
            items,
            next: next_link(&response)?,
        })
    }

    /// Every page of a listing, up to `max_pages`. `keep_going` sees each page's items
    /// and can stop the listing early (for listings sorted newest first).
    ///
    /// # Errors
    /// As [`Self::page`].
    pub fn list<T: DeserializeOwned>(
        &self,
        first: &str,
        max_pages: usize,
        mut keep_going: impl FnMut(&[T]) -> bool,
    ) -> Result<Listing<T>, GitHubError> {
        let mut items = Vec::new();
        let mut url = Some(first.to_owned());
        let mut pages = 0;
        while let Some(current) = url.take() {
            if pages == max_pages {
                return Ok(Listing {
                    items,
                    complete: false,
                });
            }
            pages += 1;
            let page = self.page::<T>(&current)?;
            let go_on = keep_going(&page.items);
            items.extend(page.items);
            if !go_on {
                // The caller has everything it asked for.
                return Ok(Listing {
                    items,
                    complete: true,
                });
            }
            url = page.next;
        }
        Ok(Listing {
            items,
            complete: true,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn next_links_must_stay_on_the_api_host() {
        let page = |link: &str| {
            HttpResponse::new(
                200,
                vec![("Link".to_owned(), link.to_owned())],
                "[]".to_owned(),
            )
        };
        let ok = page(
            "<https://api.github.com/repositories/1/pulls?page=2>; rel=\"next\", \
             <https://api.github.com/repositories/1/pulls?page=5>; rel=\"last\"",
        );
        assert_eq!(
            next_link(&ok).unwrap().as_deref(),
            Some("https://api.github.com/repositories/1/pulls?page=2")
        );
        let last = page("<https://api.github.com/x?page=1>; rel=\"prev\"");
        assert_eq!(next_link(&last).unwrap(), None);
        let evil = page("<https://evil.example/steal?page=2>; rel=\"next\"");
        assert!(next_link(&evil).is_err());
        let plain = page("<http://api.github.com/x?page=2>; rel=\"next\"");
        assert!(next_link(&plain).is_err());
    }
}
