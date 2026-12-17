//! Connector errors. Every message is written by the app and tells you what to do; none
//! contains a token, a URL query or a response body.

use chrono::{DateTime, Utc};
use thiserror::Error;
use worklog_core::StoreError;
use worklog_http::HttpError;

/// Why a GitHub request or sync step failed.
#[derive(Debug, Error)]
pub enum GitHubError {
    /// 401: the token is wrong, expired or revoked.
    #[error(
        "GitHub rejected the token (expired, revoked or mistyped). Create a new fine-grained \
         token and enter it again (Replace token, for an existing connection)."
    )]
    Unauthorized,
    /// 403 "Resource not accessible by personal access token".
    #[error(
        "the token is missing a permission: {needed}. On GitHub, edit the token and set this \
         repository permission, then sync again."
    )]
    MissingPermission {
        /// The permission(s) GitHub accepts, in words (`Pull requests: Read`).
        needed: String,
    },
    /// 403 because an organisation enforces SAML single sign-on.
    #[error(
        "the organisation requires single sign-on for this token. On GitHub, open the token's \
         settings and authorise it for the organisation."
    )]
    SsoRequired,
    /// Any other 403.
    #[error("GitHub refused access to this resource (403). Check the token's repository access.")]
    Forbidden,
    /// 404 or 410.
    #[error(
        "not found, or not visible to this token. For a fine-grained token, add the repository \
         under the token's repository access."
    )]
    NotFound,
    /// Rate limited for longer than the sync waits.
    #[error("GitHub's rate limit was reached; try again after {}", until.map_or_else(|| "a few minutes".to_owned(), |t| t.format("%H:%M UTC").to_string()))]
    RateLimited {
        /// When the limit resets, when GitHub said.
        until: Option<DateTime<Utc>>,
    },
    /// 5xx after retries.
    #[error("GitHub had a server error ({status}) several times in a row; try again later")]
    Server {
        /// The last status.
        status: u16,
    },
    /// Any other unexpected status.
    #[error("GitHub answered with an unexpected status ({status})")]
    UnexpectedStatus {
        /// The status.
        status: u16,
    },
    /// The body was not what the API documents.
    #[error("GitHub sent a response the app could not read ({what})")]
    Malformed {
        /// What was wrong, in words.
        what: &'static str,
    },
    /// The token belongs to another GitHub account than the connection.
    #[error(
        "this token belongs to another GitHub account than the connection; enter a token of \
         the connected account, or add a separate connection"
    )]
    AccountMismatch,
    /// No token is stored for the connection.
    #[error("the connection has no token; enter a new token with Replace token")]
    TokenMissing,
    /// No response.
    #[error(transparent)]
    Http(#[from] HttpError),
    /// Storage failed.
    #[error(transparent)]
    Store(#[from] StoreError),
}

impl GitHubError {
    /// Short stable code for sync status and logs.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::Unauthorized => "unauthorized",
            Self::MissingPermission { .. } => "missing_permission",
            Self::SsoRequired => "sso_required",
            Self::Forbidden => "forbidden",
            Self::NotFound => "not_found",
            Self::RateLimited { .. } => "rate_limited",
            Self::Server { .. } => "server_error",
            Self::UnexpectedStatus { .. } => "unexpected_status",
            Self::Malformed { .. } => "malformed_response",
            Self::AccountMismatch => "account_mismatch",
            Self::TokenMissing => "token_missing",
            Self::Http(err) => err.code(),
            Self::Store(_) => "storage",
        }
    }

    /// Whether every other repository would fail the same way, so a sync stops.
    #[must_use]
    pub fn stops_sync(&self) -> bool {
        matches!(
            self,
            Self::Unauthorized
                | Self::RateLimited { .. }
                | Self::AccountMismatch
                | Self::TokenMissing
                | Self::Store(_)
                | Self::Http(
                    HttpError::Certificate(_) | HttpError::HostNotFound | HttpError::Proxy
                )
        )
    }
}

/// Turns `X-Accepted-GitHub-Permissions` (`pull_requests=read; contents=read`, sets
/// separated by `;`, permissions within a set by `,`) into words:
/// `Pull requests: Read or Contents: Read`.
#[must_use]
pub fn describe_permissions(header: &str) -> String {
    let sets: Vec<String> = header
        .split(';')
        .map(|set| {
            set.split(',')
                .filter_map(|pair| {
                    let (name, level) = pair.trim().split_once('=')?;
                    Some(format!(
                        "{}: {}",
                        permission_name(name.trim()),
                        capitalise(level.trim())
                    ))
                })
                .collect::<Vec<_>>()
                .join(" and ")
        })
        .filter(|set| !set.is_empty())
        .collect();
    if sets.is_empty() {
        "Pull requests: Read".to_owned()
    } else {
        sets.join(" or ")
    }
}

fn permission_name(name: &str) -> String {
    match name {
        "pull_requests" => "Pull requests".to_owned(),
        "contents" => "Contents".to_owned(),
        "metadata" => "Metadata".to_owned(),
        "issues" => "Issues".to_owned(),
        other => capitalise(&other.replace('_', " ")),
    }
}

fn capitalise(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepted_permissions_are_described_in_words() {
        assert_eq!(
            describe_permissions("pull_requests=read"),
            "Pull requests: Read"
        );
        assert_eq!(
            describe_permissions("pull_requests=read; contents=read"),
            "Pull requests: Read or Contents: Read"
        );
        assert_eq!(
            describe_permissions("issues=read,pull_requests=read"),
            "Issues: Read and Pull requests: Read"
        );
        assert_eq!(describe_permissions(""), "Pull requests: Read");
    }

    #[test]
    fn codes_are_short_identifiers() {
        for err in [
            GitHubError::Unauthorized,
            GitHubError::NotFound,
            GitHubError::RateLimited { until: None },
            GitHubError::Http(HttpError::Timeout),
        ] {
            let code = err.code();
            assert!(
                code.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'),
                "{code}"
            );
        }
    }
}
