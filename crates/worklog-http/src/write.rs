//! Writing, apart from reading (ADR-0022): [`WriteClient`] and its implementation.

use std::fmt;
use std::time::Duration;

use ureq::config::ConfigBuilder;
use ureq::typestate::AgentScope;

use crate::{
    Auth, DEFAULT_BODY_LIMIT, HttpError, HttpResponse, base_config, is_https, loggable_url,
    map_error, read_response,
};

/// A client that changes things on a server.
///
/// It is not part of [`HttpClient`](crate::HttpClient), and nothing implements both, so
/// code that was given a reading client cannot write.
///
/// After an error the caller often cannot know whether the server acted: a timeout, a
/// broken connection or an unreadable answer can follow a completed write. Nothing here
/// retries, and callers must not repeat a write without checking.
pub trait WriteClient: fmt::Debug + Send + Sync {
    /// Sends `POST url` with a JSON `body`. Any status except a redirect is a response.
    ///
    /// # Errors
    /// [`HttpError::Redirect`] when the server answered with a redirect, which is never
    /// followed; other [`HttpError`]s when no response was received.
    fn post_json(
        &self,
        url: &str,
        headers: &[(&str, &str)],
        auth: Auth<'_>,
        body: &str,
    ) -> Result<HttpResponse, HttpError>;

    /// Sends `DELETE url`. Any status except a redirect is a response.
    ///
    /// # Errors
    /// As [`Self::post_json`].
    fn delete(
        &self,
        url: &str,
        headers: &[(&str, &str)],
        auth: Auth<'_>,
    ) -> Result<HttpResponse, HttpError>;
}

/// The production [`WriteClient`]: the TLS, proxy and timeout rules of
/// [`UreqClient`](crate::UreqClient), but no redirects and no reused connections.
pub struct UreqWriteClient {
    agent: ureq::Agent,
    body_limit: u64,
}

impl fmt::Debug for UreqWriteClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UreqWriteClient")
            .field("body_limit", &self.body_limit)
            .finish_non_exhaustive()
    }
}

impl Default for UreqWriteClient {
    fn default() -> Self {
        Self::new(Duration::from_secs(30))
    }
}

impl UreqWriteClient {
    /// A client with `timeout` for each whole request.
    #[must_use]
    pub fn new(timeout: Duration) -> Self {
        Self::from_config(base_config(timeout))
    }

    fn from_config(config: ConfigBuilder<AgentScope>) -> Self {
        let config = config
            .max_redirects(0)
            // A reused connection the server has just closed would make a write that
            // never arrived look like one that may have.
            .max_idle_connections(0)
            .build();
        Self {
            agent: ureq::Agent::new_with_config(config),
            body_limit: DEFAULT_BODY_LIMIT,
        }
    }

    fn finish(
        &self,
        result: Result<ureq::http::Response<ureq::Body>, ureq::Error>,
    ) -> Result<HttpResponse, HttpError> {
        let response = result.map_err(|err| map_error(err, self.body_limit))?;
        if response.status().is_redirection() {
            return Err(HttpError::Redirect);
        }
        read_response(response, self.body_limit)
    }

    fn send_post(
        &self,
        url: &str,
        headers: &[(&str, &str)],
        auth: Auth<'_>,
        body: &str,
    ) -> Result<HttpResponse, HttpError> {
        let mut request = self.agent.post(url);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let request = request
            .header("Content-Type", "application/json")
            .header("Authorization", auth.header_value()?);
        tracing::debug!(url = loggable_url(url), "POST");
        self.finish(request.send(body))
    }

    fn send_delete(
        &self,
        url: &str,
        headers: &[(&str, &str)],
        auth: Auth<'_>,
    ) -> Result<HttpResponse, HttpError> {
        let mut request = self.agent.delete(url);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let request = request.header("Authorization", auth.header_value()?);
        tracing::debug!(url = loggable_url(url), "DELETE");
        self.finish(request.call())
    }
}

impl WriteClient for UreqWriteClient {
    fn post_json(
        &self,
        url: &str,
        headers: &[(&str, &str)],
        auth: Auth<'_>,
        body: &str,
    ) -> Result<HttpResponse, HttpError> {
        if !is_https(url) {
            return Err(HttpError::NotHttps);
        }
        self.send_post(url, headers, auth, body)
    }

    fn delete(
        &self,
        url: &str,
        headers: &[(&str, &str)],
        auth: Auth<'_>,
    ) -> Result<HttpResponse, HttpError> {
        if !is_https(url) {
            return Err(HttpError::NotHttps);
        }
        self.send_delete(url, headers, auth)
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread::JoinHandle;

    use worklog_credentials::Secret;

    use super::*;

    const TOKEN: &str = "WriteTokenMustNeverLeak";

    /// Answers one request on 127.0.0.1 in plain text and returns what it received.
    fn one_answer(answer: &'static str) -> (String, JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/worklog?x=1", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut received = Vec::new();
            let mut buffer = [0_u8; 1024];
            while !complete(&received) {
                match stream.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => received.extend_from_slice(&buffer[..n]),
                }
            }
            stream.write_all(answer.as_bytes()).unwrap();
            String::from_utf8(received).unwrap()
        });
        (url, server)
    }

    /// Whether the head and the announced body have arrived.
    fn complete(received: &[u8]) -> bool {
        let text = String::from_utf8_lossy(received).to_ascii_lowercase();
        let Some((head, body)) = text.split_once("\r\n\r\n") else {
            return false;
        };
        let length = head
            .lines()
            .find_map(|line| line.strip_prefix("content-length: "))
            .map_or(0, |value| value.trim().parse().unwrap());
        body.len() >= length
    }

    /// The client without the `https` rule and proxies, for the local listeners.
    fn local() -> UreqWriteClient {
        UreqWriteClient::from_config(
            base_config(Duration::from_secs(5))
                .https_only(false)
                .proxy(None),
        )
    }

    fn token() -> Secret {
        Secret::new(TOKEN.to_owned()).unwrap()
    }

    #[test]
    fn a_post_carries_the_body_and_basic_auth() {
        let (url, server) =
            one_answer("HTTP/1.1 201 Created\r\nContent-Length: 11\r\n\r\n{\"id\":\"10\"}");
        let token = token();
        let auth = Auth::Basic {
            user: "me",
            token: &token,
        };
        let response = local()
            .send_post(&url, &[("Accept", "application/json")], auth, "{\"a\":1}")
            .unwrap();
        assert_eq!(
            (response.status(), response.body()),
            (201, "{\"id\":\"10\"}")
        );
        let request = server.join().unwrap().to_lowercase();
        assert!(
            request.starts_with("post /worklog?x=1 http/1.1"),
            "{request}"
        );
        assert!(request.contains("content-type: application/json"));
        assert!(request.contains("authorization: basic "));
        assert!(request.ends_with("\r\n\r\n{\"a\":1}"), "{request}");
    }

    #[test]
    fn a_delete_accepts_an_empty_answer() {
        let (url, server) = one_answer("HTTP/1.1 204 No Content\r\n\r\n");
        let token = token();
        let response = local()
            .send_delete(&url, &[], Auth::Bearer(&token))
            .unwrap();
        assert_eq!((response.status(), response.body()), (204, ""));
        assert!(server.join().unwrap().starts_with("DELETE /worklog"));
    }

    #[test]
    fn a_refusal_is_a_response_not_an_error() {
        let (url, server) = one_answer("HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n");
        let token = token();
        let response = local()
            .send_post(&url, &[], Auth::Bearer(&token), "{}")
            .unwrap();
        assert_eq!(response.status(), 400);
        server.join().unwrap();
    }

    #[test]
    fn redirects_are_refused_and_never_followed() {
        // Where the redirects point: nothing may ever connect here.
        let target = TcpListener::bind("127.0.0.1:0").unwrap();
        target.set_nonblocking(true).unwrap();
        let address = target.local_addr().unwrap();
        let token = token();
        for status in [301, 302, 303, 307, 308] {
            let answer: &'static str = Box::leak(
                format!(
                    "HTTP/1.1 {status} Moved\r\nLocation: http://{address}/\r\n\
                     Content-Length: 0\r\n\r\n"
                )
                .into_boxed_str(),
            );
            let (url, server) = one_answer(answer);
            let posted = local().send_post(&url, &[], Auth::Bearer(&token), "{}");
            assert_eq!(posted, Err(HttpError::Redirect), "POST {status}");
            server.join().unwrap();
            let (url, server) = one_answer(answer);
            let deleted = local().send_delete(&url, &[], Auth::Bearer(&token));
            assert_eq!(deleted, Err(HttpError::Redirect), "DELETE {status}");
            server.join().unwrap();
        }
        let err = target.accept().unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::WouldBlock);
    }

    #[test]
    fn plain_http_is_refused_before_any_connection() {
        let client = UreqWriteClient::default();
        let token = token();
        for url in ["http://demo.atlassian.net/x", "demo.atlassian.net/x"] {
            let auth = Auth::Bearer(&token);
            assert_eq!(
                client.post_json(url, &[], auth, "{}"),
                Err(HttpError::NotHttps)
            );
            assert_eq!(client.delete(url, &[], auth), Err(HttpError::NotHttps));
        }
    }

    #[test]
    fn debug_and_errors_carry_no_token_or_query() {
        let token = token();
        // Nothing listens on the port once the listener is dropped.
        let port = {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap().port()
        };
        let url = format!("http://127.0.0.1:{port}/x?secret-query=1");
        let client = local();
        let err = client
            .send_post(&url, &[], Auth::Bearer(&token), "secret body")
            .unwrap_err();
        let text = format!("{client:?} {err:?} {err}");
        assert!(text.starts_with("UreqWriteClient"));
        for hidden in [TOKEN, "secret-query", "secret body"] {
            assert!(!text.contains(hidden), "{text}");
        }
    }
}
