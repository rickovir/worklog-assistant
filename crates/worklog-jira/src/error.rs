//! Connector errors. Every message is written by the app and tells you what to do; none
//! contains a token, an email address, a URL, the text you entered or a response body.

use chrono::{DateTime, Utc};
use thiserror::Error;
use worklog_http::HttpError;

/// Why a Jira request or check failed.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum JiraError {
    /// The site address is not a Jira Cloud address.
    #[error("the Jira site address cannot be used: {reason}")]
    InvalidSite {
        /// Fixed description of the rule broken.
        reason: &'static str,
    },
    /// The text is not a cloud ID.
    #[error("the cloud ID cannot be used: it has only letters, digits and hyphens")]
    InvalidCloudId,
    /// The text is not an account email address.
    #[error("enter the email address of your Atlassian account")]
    InvalidEmail,
    /// The ticket query is empty or too long.
    #[error("the ticket query cannot be used: {reason}")]
    InvalidQuery {
        /// Fixed description of the rule broken.
        reason: &'static str,
    },
    /// The text is not a ticket key.
    #[error("this is not a Jira ticket key; a key looks like DEMO-12")]
    InvalidTicketKey,
    /// The site did not tell its cloud ID.
    #[error(
        "the cloud ID of this site could not be found. Check the site address, or copy the \
         ID from admin.atlassian.com (Apps > Sites; it follows /s/ in the address bar)."
    )]
    CloudIdNotFound,
    /// 400 for the ticket query.
    #[error(
        "Jira did not accept the ticket query (400). Try it in Jira's own issue search and \
         correct it."
    )]
    QueryRejected,
    /// 400 for anything else.
    #[error("Jira did not accept the request (400)")]
    BadRequest,
    /// 401: the token is wrong, expired or revoked, or belongs to another email address.
    #[error(
        "Jira rejected the sign-in (401). The token may have expired (tokens last at most \
         365 days); replace it. Also check the email address, and whether the token was \
         created with scopes: if so it needs read:jira-user, read:jira-work and \
         write:jira-work."
    )]
    Unauthorized,
    /// A token with scopes lacks the one this request needs.
    #[error(
        "the token is missing the scope {scope}. Create a token that has it and replace this one."
    )]
    MissingScope {
        /// The classic scope, as Atlassian's documentation names it.
        scope: &'static str,
    },
    /// 403.
    #[error(
        "Jira refused access (403). Your account may lack permission, or your company may \
         not allow API tokens."
    )]
    Forbidden,
    /// 400 for a worklog. Jira answers this, not 403, without the project permission.
    #[error(
        "Jira did not accept the worklog (400). Your account may lack the permission \
         \"Work on issues\" in this project."
    )]
    WorklogRejected,
    /// 403 for a worklog.
    #[error(
        "Jira refused to add the worklog (403). Your account may lack permission, and a token \
         with scopes needs write:jira-work."
    )]
    WorklogForbidden,
    /// 413 for a worklog.
    #[error("this ticket has reached Jira's limit of worklogs (413)")]
    WorklogLimit,
    /// The id of a worklog is not one Jira gives.
    #[error("this worklog has no usable Jira id")]
    InvalidWorklogId,
    /// 400 for a removal. Jira answers this, not 403, without the project permission.
    #[error(
        "Jira did not remove the worklog (400). Your account may lack the permission \
         \"Delete own worklogs\" in this project."
    )]
    RemovalRejected,
    /// 403 for a removal.
    #[error(
        "Jira refused to remove the worklog (403). Your account may lack permission, and a \
         token with scopes needs write:jira-work."
    )]
    RemovalForbidden,
    /// 404 or 410 for a removal, and it could not be seen that the worklog is gone.
    #[error(
        "Jira removed nothing (404), and the app could not see that the worklog is gone. Your \
         account may no longer see the ticket, or time tracking may be off."
    )]
    WorklogNotFound,
    /// 404 or 410.
    #[error("not found in Jira, or not visible to your account (404)")]
    NotFound,
    /// 404 or 410 when signing in: the address is wrong.
    #[error("there is no Jira at this address (404). Check the site address and the cloud ID.")]
    SiteNotFound,
    /// Rate limited for longer than the app waits.
    #[error("Jira's rate limit was reached; try again after {}", until.map_or_else(|| "a few minutes".to_owned(), |t| t.format("%H:%M UTC").to_string()))]
    RateLimited {
        /// When the limit resets, when known.
        until: Option<DateTime<Utc>>,
    },
    /// 5xx after retries.
    #[error("Jira had a server error ({status}) several times in a row; try again later")]
    Server {
        /// The last status.
        status: u16,
    },
    /// Any other unexpected status.
    #[error("Jira answered with an unexpected status ({status})")]
    UnexpectedStatus {
        /// The status.
        status: u16,
    },
    /// The body was not what the API documents.
    #[error("Jira sent a response the app could not read ({what})")]
    Malformed {
        /// What was wrong, in words.
        what: &'static str,
    },
    /// No response.
    #[error(transparent)]
    Http(#[from] HttpError),
}

impl JiraError {
    /// Short stable code for logs and the access check.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidSite { .. } => "invalid_site",
            Self::InvalidCloudId => "invalid_cloud_id",
            Self::InvalidEmail => "invalid_email",
            Self::InvalidQuery { .. } => "invalid_query",
            Self::InvalidTicketKey => "invalid_ticket_key",
            Self::CloudIdNotFound => "cloud_id_not_found",
            Self::QueryRejected => "query_rejected",
            Self::BadRequest => "bad_request",
            Self::Unauthorized => "unauthorized",
            Self::MissingScope { .. } => "missing_scope",
            Self::Forbidden => "forbidden",
            Self::WorklogRejected => "worklog_rejected",
            Self::WorklogForbidden => "worklog_forbidden",
            Self::WorklogLimit => "worklog_limit",
            Self::InvalidWorklogId => "invalid_worklog_id",
            Self::RemovalRejected => "removal_rejected",
            Self::RemovalForbidden => "removal_forbidden",
            Self::WorklogNotFound => "worklog_not_found",
            Self::NotFound => "not_found",
            Self::SiteNotFound => "site_not_found",
            Self::RateLimited { .. } => "rate_limited",
            Self::Server { .. } => "server_error",
            Self::UnexpectedStatus { .. } => "unexpected_status",
            Self::Malformed { .. } => "malformed_response",
            Self::Http(err) => err.code(),
        }
    }
}
