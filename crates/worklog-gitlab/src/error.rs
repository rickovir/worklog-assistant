//! Connector errors. Every message is written by the app and tells you what to do; none
//! contains a token, a URL query or a response body.

use chrono::{DateTime, Utc};
use thiserror::Error;
use worklog_core::StoreError;
use worklog_http::HttpError;

/// Why a GitLab request or sync step failed.
#[derive(Debug, Error)]
pub enum GitLabError {
    /// 401: the token is wrong, expired or revoked.
    #[error(
        "GitLab rejected the token (expired, revoked or mistyped). Create a new personal \
         access token with the read_api scope and enter it again (Replace token, for an \
         existing connection)."
    )]
    Unauthorized,
    /// 403 `insufficient_scope`: the token lacks `read_api`.
    #[error(
        "the token does not have the read_api scope. In GitLab, create a personal access \
         token with read_api and enter it with Replace token."
    )]
    InsufficientScope,
    /// Any other 403: your role does not allow it.
    #[error(
        "GitLab refused access (403). Your role in this project may not allow reading merge \
         requests; ask for at least the Reporter role."
    )]
    Forbidden,
    /// 404.
    #[error(
        "not found, or not visible to your GitLab account. Check the project path and that you \
         are a member of the project."
    )]
    NotFound,
    /// Rate limited for longer than the sync waits.
    #[error("GitLab's rate limit was reached; try again after {}", until.map_or_else(|| "a few minutes".to_owned(), |t| t.format("%H:%M UTC").to_string()))]
    RateLimited {
        /// When the limit resets, when GitLab said.
        until: Option<DateTime<Utc>>,
    },
    /// 5xx after retries.
    #[error("GitLab had a server error ({status}) several times in a row; try again later")]
    Server {
        /// The last status.
        status: u16,
    },
    /// Any other unexpected status.
    #[error("GitLab answered with an unexpected status ({status})")]
    UnexpectedStatus {
        /// The status.
        status: u16,
    },
    /// The body was not what the API documents.
    #[error("GitLab sent a response the app could not read ({what})")]
    Malformed {
        /// What was wrong, in words.
        what: &'static str,
    },
    /// The address answers, but not with the GitLab REST API.
    #[error(
        "no GitLab API was found at this address. Enter the address you open GitLab with, \
         such as https://gitlab.example.com or https://example.com:8443/gitlab"
    )]
    NotGitLab,
    /// The token belongs to another account than the connection.
    #[error(
        "this token belongs to another GitLab account than the connection; enter a token of \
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

impl GitLabError {
    /// Short stable code for sync status and logs.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::Unauthorized => "unauthorized",
            Self::InsufficientScope => "insufficient_scope",
            Self::Forbidden => "forbidden",
            Self::NotFound => "not_found",
            Self::RateLimited { .. } => "rate_limited",
            Self::Server { .. } => "server_error",
            Self::UnexpectedStatus { .. } => "unexpected_status",
            Self::Malformed { .. } => "malformed_response",
            Self::NotGitLab => "not_gitlab",
            Self::AccountMismatch => "account_mismatch",
            Self::TokenMissing => "token_missing",
            Self::Http(err) => err.code(),
            Self::Store(_) => "storage",
        }
    }

    /// Whether every other project would fail the same way, so a sync stops.
    #[must_use]
    pub fn stops_sync(&self) -> bool {
        matches!(
            self,
            Self::Unauthorized
                | Self::InsufficientScope
                | Self::RateLimited { .. }
                | Self::NotGitLab
                | Self::AccountMismatch
                | Self::TokenMissing
                | Self::Store(_)
                | Self::Http(
                    HttpError::Certificate(_) | HttpError::HostNotFound | HttpError::Proxy
                )
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_short_identifiers() {
        for err in [
            GitLabError::Unauthorized,
            GitLabError::InsufficientScope,
            GitLabError::NotFound,
            GitLabError::NotGitLab,
            GitLabError::RateLimited { until: None },
            GitLabError::Http(HttpError::Timeout),
        ] {
            let code = err.code();
            assert!(
                code.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'),
                "{code}"
            );
        }
    }
}
