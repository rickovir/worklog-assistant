//! HTTPS clients for provider connectors (ADR-0009, ADR-0015, ADR-0022).
//!
//! - [`HttpClient`] is the port connectors read with: one `GET`, a response with status,
//!   headers and a size-capped text body. Tests use fakes of it, so no connector test
//!   needs the network.
//! - [`UreqClient`] is the implementation: `ureq` 3.6.0 (pinned exactly), certificates
//!   checked against the Windows certificate store through `rustls-platform-verifier`,
//!   `https` only, a global timeout, no automatic error statuses, and the token sent only
//!   to the same host when a redirect is followed.
//! - [`WriteClient`] and [`UreqWriteClient`] are the separate port and implementation for
//!   `POST` and `DELETE`. [`UreqClient`] does not implement the trait, so a connector that
//!   is given an [`HttpClient`] cannot write. Writes follow no redirect, are never
//!   retried here, and each uses a new connection.
//!
//! There is no way to switch certificate verification off. Tokens arrive as a
//! [`Secret`] inside [`Auth`], are copied only into zeroed-on-drop buffers for the
//! `Authorization` header, and that header is marked sensitive. URLs are logged without their query
//! string; bodies and tokens are never logged.
#![forbid(unsafe_code)]

mod auth;
mod wait;
mod write;

pub use auth::Auth;
pub use write::{UreqWriteClient, WriteClient};

pub use wait::{SystemWaiter, WaitPolicy, Waiter};

use std::fmt;
use std::time::Duration;

use thiserror::Error;
use ureq::config::{ConfigBuilder, RedirectAuthHeaders};
use ureq::tls::{RootCerts, TlsConfig};
use ureq::typestate::AgentScope;

/// `User-Agent` sent with every request (GitHub requires one).
pub const USER_AGENT: &str = concat!("WorklogAssistant/", env!("CARGO_PKG_VERSION"));

/// Largest response body read, in bytes. Provider pages are far smaller.
pub const DEFAULT_BODY_LIMIT: u64 = 16 * 1024 * 1024;

/// A response: status, headers (names lowercase) and the body as text.
#[derive(Clone, PartialEq, Eq)]
pub struct HttpResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl fmt::Debug for HttpResponse {
    // The body may hold other people's data; it is never printed.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpResponse")
            .field("status", &self.status)
            .field("body_bytes", &self.body.len())
            .finish_non_exhaustive()
    }
}

impl HttpResponse {
    /// A response. Header names are compared case-insensitively.
    #[must_use]
    pub fn new(status: u16, headers: Vec<(String, String)>, body: String) -> Self {
        let headers = headers
            .into_iter()
            .map(|(name, value)| (name.to_ascii_lowercase(), value))
            .collect();
        Self {
            status,
            headers,
            body,
        }
    }

    /// HTTP status code.
    #[must_use]
    pub fn status(&self) -> u16 {
        self.status
    }

    /// The first value of a header, by case-insensitive name.
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        let name = name.to_ascii_lowercase();
        self.headers
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, value)| value.as_str())
    }

    /// The body text.
    #[must_use]
    pub fn body(&self) -> &str {
        &self.body
    }
}

/// A request that produced no HTTP response. Messages never contain a URL query, a
/// token or a response body.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum HttpError {
    /// Only `https` URLs are requested.
    #[error("only https addresses are used")]
    NotHttps,
    /// The certificate or TLS handshake was rejected.
    #[error("the server's certificate or secure connection was not accepted ({0})")]
    Certificate(String),
    /// No response in time.
    #[error("the connection timed out")]
    Timeout,
    /// DNS failed.
    #[error("the host name could not be found; check the network connection")]
    HostNotFound,
    /// The connection failed or broke.
    #[error("could not connect ({0})")]
    Connection(String),
    /// A proxy refused or could not be used.
    #[error("the proxy could not be used; check HTTPS_PROXY / ALL_PROXY")]
    Proxy,
    /// More redirects than allowed, or a redirect that could not be followed.
    #[error("the server redirected too often or to an unusable address")]
    Redirect,
    /// The body exceeded the limit.
    #[error("the response was larger than {limit} bytes")]
    TooLarge {
        /// The limit.
        limit: u64,
    },
    /// A user name for Basic authentication that cannot be sent: empty, or with a colon or
    /// a control character.
    #[error("the user name cannot be used to sign in")]
    InvalidUserName,
    /// Anything else.
    #[error("unexpected network error")]
    Other,
}

impl HttpError {
    /// Short stable code for logs and sync status.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::NotHttps => "not_https",
            Self::Certificate(_) => "certificate",
            Self::Timeout => "timeout",
            Self::HostNotFound => "host_not_found",
            Self::Connection(_) => "connection",
            Self::Proxy => "proxy",
            Self::Redirect => "redirect",
            Self::TooLarge { .. } => "response_too_large",
            Self::InvalidUserName => "invalid_user_name",
            Self::Other => "network",
        }
    }
}

/// One read-only HTTP client.
pub trait HttpClient: fmt::Debug + Send + Sync {
    /// Sends `GET url` with `headers`, and an `Authorization` header when `auth` is given.
    /// Any status is a response, not an error.
    ///
    /// # Errors
    /// [`HttpError`] when no response was received.
    fn get(
        &self,
        url: &str,
        headers: &[(&str, &str)],
        auth: Option<Auth<'_>>,
    ) -> Result<HttpResponse, HttpError>;
}

/// The URL up to (not including) its query string, for logs.
#[must_use]
pub fn loggable_url(url: &str) -> &str {
    url.split(['?', '#']).next().unwrap_or_default()
}

fn is_https(url: &str) -> bool {
    url.get(..8)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("https://"))
}

/// The production client (see the crate docs).
pub struct UreqClient {
    agent: ureq::Agent,
    body_limit: u64,
}

impl fmt::Debug for UreqClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UreqClient")
            .field("body_limit", &self.body_limit)
            .finish_non_exhaustive()
    }
}

impl Default for UreqClient {
    fn default() -> Self {
        Self::new(Duration::from_secs(30))
    }
}

impl UreqClient {
    /// A client with the Windows certificate store, `HTTPS_PROXY`/`ALL_PROXY` (with
    /// `NO_PROXY`) from the environment, and `timeout` for each whole request.
    #[must_use]
    pub fn new(timeout: Duration) -> Self {
        let config = base_config(timeout)
            .max_redirects(5)
            .redirect_auth_headers(RedirectAuthHeaders::SameHost)
            .build();
        Self {
            agent: ureq::Agent::new_with_config(config),
            body_limit: DEFAULT_BODY_LIMIT,
        }
    }
}

/// What reading and writing share: Windows certificate store, environment proxies,
/// `https` only, statuses as responses, `timeout` for the whole request.
fn base_config(timeout: Duration) -> ConfigBuilder<AgentScope> {
    ureq::Agent::config_builder()
        .tls_config(
            TlsConfig::builder()
                .root_certs(RootCerts::PlatformVerifier)
                .build(),
        )
        .proxy(ureq::Proxy::try_from_env())
        .https_only(true)
        .http_status_as_error(false)
        .user_agent(USER_AGENT)
        .timeout_global(Some(timeout))
}

/// Status, text headers and the size-capped body.
fn read_response(
    mut response: ureq::http::Response<ureq::Body>,
    limit: u64,
) -> Result<HttpResponse, HttpError> {
    let status = response.status().as_u16();
    let headers = response
        .headers()
        .iter()
        .filter_map(|(name, value)| {
            value
                .to_str()
                .ok()
                .map(|value| (name.as_str().to_owned(), value.to_owned()))
        })
        .collect();
    let body = response
        .body_mut()
        .with_config()
        .limit(limit)
        .read_to_string()
        .map_err(|err| map_error(err, limit))?;
    Ok(HttpResponse::new(status, headers, body))
}

fn map_error(err: ureq::Error, limit: u64) -> HttpError {
    match err {
        ureq::Error::Timeout(_) => HttpError::Timeout,
        ureq::Error::HostNotFound => HttpError::HostNotFound,
        ureq::Error::Tls(reason) => HttpError::Certificate(reason.to_owned()),
        ureq::Error::Rustls(err) => HttpError::Certificate(err.to_string()),
        ureq::Error::Pem(_) => HttpError::Certificate("invalid certificate".to_owned()),
        ureq::Error::Io(err) => HttpError::Connection(err.kind().to_string()),
        ureq::Error::ConnectionFailed => HttpError::Connection("connection failed".to_owned()),
        ureq::Error::BodyExceedsLimit(_) => HttpError::TooLarge { limit },
        ureq::Error::InvalidProxyUrl | ureq::Error::ConnectProxyFailed(_) => HttpError::Proxy,
        ureq::Error::TooManyRedirects | ureq::Error::RedirectFailed => HttpError::Redirect,
        ureq::Error::RequireHttpsOnly(_) | ureq::Error::TlsRequired => HttpError::NotHttps,
        _ => HttpError::Other,
    }
}

impl HttpClient for UreqClient {
    fn get(
        &self,
        url: &str,
        headers: &[(&str, &str)],
        auth: Option<Auth<'_>>,
    ) -> Result<HttpResponse, HttpError> {
        if !is_https(url) {
            return Err(HttpError::NotHttps);
        }
        let mut request = self.agent.get(url);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        if let Some(auth) = auth {
            request = request.header("Authorization", auth.header_value()?);
        }
        tracing::debug!(url = loggable_url(url), "GET");
        let response = request
            .call()
            .map_err(|err| map_error(err, self.body_limit))?;
        read_response(response, self.body_limit)
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    use worklog_credentials::Secret;

    use super::*;

    #[test]
    fn headers_are_found_case_insensitively() {
        let response = HttpResponse::new(
            200,
            vec![("X-RateLimit-Remaining".to_owned(), "42".to_owned())],
            "{}".to_owned(),
        );
        assert_eq!(response.header("x-ratelimit-remaining"), Some("42"));
        assert_eq!(response.header("X-RATELIMIT-REMAINING"), Some("42"));
        assert_eq!(response.header("link"), None);
    }

    #[test]
    fn response_debug_never_shows_the_body() {
        let response = HttpResponse::new(200, Vec::new(), "secret comment".to_owned());
        assert!(!format!("{response:?}").contains("secret"));
    }

    #[test]
    fn logged_urls_drop_the_query() {
        assert_eq!(
            loggable_url("https://api.github.com/user/repos?per_page=100&page=2"),
            "https://api.github.com/user/repos"
        );
    }

    #[test]
    fn plain_http_is_refused_before_any_connection() {
        let client = UreqClient::default();
        let token = Secret::new("t0ken".to_owned()).unwrap();
        for url in [
            "http://api.github.com/user",
            "ftp://x",
            "api.github.com/user",
        ] {
            assert_eq!(
                client.get(url, &[], Some(Auth::Bearer(&token))),
                Err(HttpError::NotHttps),
                "{url}"
            );
        }
    }

    /// A server that answers in plain text on an `https` URL: the TLS handshake must fail
    /// and nothing is downgraded.
    #[test]
    fn a_server_without_tls_is_a_certificate_error_not_a_response() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buffer = [0_u8; 512];
                let _ = stream.read(&mut buffer);
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
            }
        });
        let client = UreqClient::new(Duration::from_secs(5));
        let result = client.get(&format!("https://127.0.0.1:{port}/"), &[], None);
        assert!(
            matches!(
                result,
                Err(HttpError::Certificate(_) | HttpError::Connection(_))
            ),
            "{result:?}"
        );
        let _ = server.join();
    }

    #[test]
    fn client_debug_is_plain() {
        assert!(format!("{:?}", UreqClient::default()).starts_with("UreqClient"));
    }
}
