//! Worklogs: adding one and removing one, the only writes of this crate, and reading what a
//! ticket has.
//!
//! Jira has no idempotency key for worklogs, so each carries a random post id in a worklog
//! property. After an unclear outcome nothing is sent again; [`find_worklog`] looks for the
//! post id instead.

use std::fmt;

use chrono::{DateTime, FixedOffset, Utc};
use serde_json::{Value, json};
use worklog_http::{HttpError, HttpResponse, WriteClient};

use crate::api::{JiraApi, SCOPE_WORK, SCOPE_WRITE, parse};
use crate::connect::ensure_signed_in;
use crate::error::JiraError;
use crate::site::TokenKind;
use crate::tickets::is_ticket_key;
use crate::wire;

/// The worklog property that holds the post id.
const PROPERTY: &str = "worklog-assistant";
const PAGE_SIZE: usize = 1000;
const ACCEPT_JSON: [(&str, &str); 1] = [("Accept", "application/json")];
/// Pages read at most. Jira Cloud allows far fewer worklogs on a ticket.
const MAX_PAGES: usize = 100;

/// A worklog to add. `Debug` shows its size only.
#[derive(Clone, Copy)]
pub struct NewWorklog<'a> {
    /// The ticket, `DEMO-12`.
    pub issue_key: &'a str,
    /// `2026-01-05T09:02:00.000+0700`.
    pub started: &'a str,
    /// Time spent.
    pub seconds: i64,
    /// Plain text; may be empty or have several lines.
    pub comment: &'a str,
    /// Random, unique to this worklog.
    pub post_id: &'a str,
}

impl fmt::Debug for NewWorklog<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NewWorklog")
            .field("seconds", &self.seconds)
            .finish_non_exhaustive()
    }
}

/// Why a change in Jira did not succeed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteError {
    /// Jira refused it, or it was never sent: nothing was changed.
    NotDone {
        /// Why.
        error: JiraError,
        /// Jira's status, when it answered.
        status: Option<u16>,
    },
    /// It may or may not have happened. Look with [`find_worklog`] or [`has_worklog`]
    /// before anything is sent again.
    Unknown {
        /// Jira's status, when it answered.
        status: Option<u16>,
    },
}

impl WriteError {
    fn not_sent(error: JiraError) -> Self {
        Self::NotDone {
            error,
            status: None,
        }
    }
}

/// How removing a worklog succeeded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Removal {
    /// Jira removed it.
    Removed,
    /// Jira did not find it, and the complete list of the ticket's worklogs does not have
    /// it: it was removed, or moved to another ticket, outside the app.
    AlreadyGone,
}

/// Text in Atlassian Document Format, one paragraph per line.
fn document(text: &str) -> Value {
    let paragraphs: Vec<Value> = text
        .lines()
        .map(|line| {
            let content = if line.is_empty() {
                json!([])
            } else {
                json!([{ "type": "text", "text": line }])
            };
            json!({ "type": "paragraph", "content": content })
        })
        .collect();
    json!({ "type": "doc", "version": 1, "content": paragraphs })
}

fn body(new: &NewWorklog<'_>) -> Value {
    let mut body = json!({
        "started": new.started,
        "timeSpentSeconds": new.seconds,
        "properties": [{ "key": PROPERTY, "value": { "postId": new.post_id } }],
    });
    if !new.comment.is_empty() {
        body["comment"] = document(new.comment);
    }
    body
}

/// Whether the request certainly did not reach Jira.
fn never_arrived(err: &HttpError) -> bool {
    matches!(
        err,
        HttpError::NotHttps
            | HttpError::InvalidUserName
            | HttpError::HostNotFound
            | HttpError::Proxy
    )
}

/// Sends one change and returns Jira's answer when it accepted it. `refused` names the
/// error for a status that says nothing was done.
///
/// Sent once. Only a 429, with which Jira says that it did nothing, is waited out and sent
/// again.
fn write(
    api: &JiraApi<'_>,
    send: impl Fn() -> Result<HttpResponse, HttpError>,
    refused: impl Fn(u16) -> JiraError,
) -> Result<HttpResponse, WriteError> {
    let mut rate_waits = 0;
    let response = loop {
        match send() {
            Ok(response) if response.status() == 429 => {
                api.wait_out(&response, &mut rate_waits)
                    .map_err(|error| WriteError::NotDone {
                        error,
                        status: Some(429),
                    })?;
            }
            Ok(response) => break response,
            Err(err) if never_arrived(&err) => return Err(WriteError::not_sent(err.into())),
            Err(err) => {
                tracing::warn!(code = err.code(), "no answer to a worklog");
                return Err(WriteError::Unknown { status: None });
            }
        }
    };
    let status = response.status();
    let error = match status {
        200..=299 => return Ok(response),
        401 if api.token_kind() == TokenKind::Scoped => {
            JiraError::MissingScope { scope: SCOPE_WRITE }
        }
        401 => JiraError::Unauthorized,
        // A proxy may give up on a request (408) that Jira is still working on.
        400..=407 | 409..=499 => refused(status),
        _ => {
            tracing::warn!(status, "a worklog was not confirmed");
            return Err(WriteError::Unknown {
                status: Some(status),
            });
        }
    };
    tracing::info!(status, code = error.code(), "Jira refused a worklog");
    Err(WriteError::NotDone {
        error,
        status: Some(status),
    })
}

/// Adds a worklog (`POST /rest/api/3/issue/{key}/worklog`) and returns Jira's id of it.
/// Signs in first: Jira also takes this request anonymously. Watchers get no email, and
/// Jira adjusts the remaining estimate itself.
///
/// # Errors
/// [`WriteError::NotDone`] when nothing was logged, [`WriteError::Unknown`] when that
/// cannot be told: no answer, a broken connection, a server error or an unreadable answer.
pub fn post_worklog(
    api: &JiraApi<'_>,
    writer: &dyn WriteClient,
    new: &NewWorklog<'_>,
) -> Result<String, WriteError> {
    if !is_ticket_key(new.issue_key) {
        return Err(WriteError::not_sent(JiraError::InvalidTicketKey));
    }
    ensure_signed_in(api).map_err(WriteError::not_sent)?;
    let url = api.url(&format!(
        "/rest/api/3/issue/{}/worklog?notifyUsers=false",
        new.issue_key
    ));
    let body = body(new).to_string();
    let response = write(
        api,
        || writer.post_json(&url, &ACCEPT_JSON, api.auth(), &body),
        |status| match status {
            400 => JiraError::WorklogRejected,
            403 => JiraError::WorklogForbidden,
            404 | 410 => JiraError::NotFound,
            413 => JiraError::WorklogLimit,
            _ => JiraError::UnexpectedStatus { status },
        },
    )?;
    match parse::<wire::Added>(&response, "worklog") {
        Ok(added) if !added.id.is_empty() => Ok(added.id),
        _ => Err(WriteError::Unknown {
            status: Some(response.status()),
        }),
    }
}

/// Removes one worklog (`DELETE /rest/api/3/issue/{key}/worklog/{id}`). Signs in first.
/// Watchers get no email, and Jira adjusts the remaining estimate itself.
///
/// Pass only an id that [`post_worklog`] or [`find_worklog`] returned: this function cannot
/// tell whose worklog it is.
///
/// A 404 alone proves nothing: Jira also answers it when the ticket is hidden from the
/// account or time tracking is off. The worklog then counts as gone only when the complete
/// list of the ticket's worklogs can be read and does not have it.
///
/// # Errors
/// [`WriteError::NotDone`] when this request removed nothing, [`WriteError::Unknown`] when
/// that cannot be told.
pub fn remove_worklog(
    api: &JiraApi<'_>,
    writer: &dyn WriteClient,
    issue_key: &str,
    worklog_id: &str,
) -> Result<Removal, WriteError> {
    if !is_ticket_key(issue_key) {
        return Err(WriteError::not_sent(JiraError::InvalidTicketKey));
    }
    // Without an id this would be the address that removes several worklogs at once.
    if worklog_id.is_empty() || !worklog_id.bytes().all(|b| b.is_ascii_digit()) {
        return Err(WriteError::not_sent(JiraError::InvalidWorklogId));
    }
    ensure_signed_in(api).map_err(WriteError::not_sent)?;
    let url = api.url(&format!(
        "/rest/api/3/issue/{issue_key}/worklog/{worklog_id}?notifyUsers=false"
    ));
    let result = write(
        api,
        || writer.delete(&url, &ACCEPT_JSON, api.auth()),
        |status| match status {
            400 => JiraError::RemovalRejected,
            403 => JiraError::RemovalForbidden,
            404 | 410 => JiraError::WorklogNotFound,
            _ => JiraError::UnexpectedStatus { status },
        },
    );
    match result {
        Ok(_) => Ok(Removal::Removed),
        Err(WriteError::NotDone {
            error: JiraError::WorklogNotFound,
            ..
        }) if has_worklog(api, issue_key, worklog_id) == Ok(false) => Ok(Removal::AlreadyGone),
        Err(err) => Err(err),
    }
}

/// Every worklog of a ticket that `filter` (query parameters) selects, oldest first. An
/// incomplete list is an error, so "not there" can be trusted.
fn list(api: &JiraApi<'_>, issue_key: &str, filter: &str) -> Result<Vec<wire::Worklog>, JiraError> {
    if !is_ticket_key(issue_key) {
        return Err(JiraError::InvalidTicketKey);
    }
    ensure_signed_in(api)?;
    let mut all: Vec<wire::Worklog> = Vec::new();
    let mut expected = None;
    for _ in 0..MAX_PAGES {
        let path = format!(
            "/rest/api/3/issue/{issue_key}/worklog?startAt={}&maxResults={PAGE_SIZE}&{filter}",
            all.len()
        );
        let page: wire::WorklogPage = api.get_json(&path, SCOPE_WORK)?;
        if *expected.get_or_insert(page.total) != page.total {
            return Err(JiraError::Malformed {
                what: "the worklogs changed while they were read",
            });
        }
        let received = page.worklogs.len();
        all.extend(page.worklogs);
        if all.len() >= page.total {
            return Ok(all);
        }
        if received == 0 {
            break;
        }
    }
    Err(JiraError::Malformed {
        what: "not all worklogs of the ticket",
    })
}

/// Jira's id of the worklog that carries `post_id`, or `None` when the ticket has none.
/// Looks at every worklog of the ticket, as its date may have been changed in Jira.
///
/// # Errors
/// Request errors, also when the ticket is gone or not all worklogs could be read. Then
/// nothing is known.
pub fn find_worklog(
    api: &JiraApi<'_>,
    issue_key: &str,
    post_id: &str,
) -> Result<Option<String>, JiraError> {
    let worklogs = list(api, issue_key, "expand=properties")?;
    Ok(worklogs
        .into_iter()
        .find(|worklog| {
            worklog.properties.iter().any(|property| {
                property.key == PROPERTY && property.value["postId"].as_str() == Some(post_id)
            })
        })
        .map(|worklog| worklog.id))
}

/// Whether the ticket has the worklog with Jira's id `worklog_id`.
///
/// # Errors
/// As [`find_worklog`]: then nothing is known.
pub fn has_worklog(
    api: &JiraApi<'_>,
    issue_key: &str,
    worklog_id: &str,
) -> Result<bool, JiraError> {
    let worklogs = list(api, issue_key, "expand=properties")?;
    Ok(worklogs.iter().any(|worklog| worklog.id == worklog_id))
}

/// Time an account has logged on a ticket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnWorklog {
    /// When the work started.
    pub started: DateTime<FixedOffset>,
    /// Time spent.
    pub seconds: i64,
}

/// The worklogs of `account_id` on a ticket that started in `from..to`, by hand or by this
/// app. Other people's are skipped.
///
/// # Errors
/// Request errors.
pub fn own_worklogs(
    api: &JiraApi<'_>,
    issue_key: &str,
    account_id: &str,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Result<Vec<OwnWorklog>, JiraError> {
    // Whether Jira counts the limits themselves is not documented; checked again below.
    let filter = format!(
        "startedAfter={}&startedBefore={}",
        from.timestamp_millis() - 1,
        to.timestamp_millis() + 1
    );
    let worklogs = list(api, issue_key, &filter)?;
    Ok(worklogs
        .into_iter()
        .filter(|worklog| {
            let author = worklog.author.as_ref();
            author.and_then(|a| a.account_id.as_deref()) == Some(account_id)
        })
        .filter_map(|worklog| {
            let started =
                DateTime::parse_from_str(worklog.started.as_deref()?, "%Y-%m-%dT%H:%M:%S%.f%z")
                    .ok()?;
            Some(OwnWorklog {
                started,
                seconds: worklog.time_spent_seconds?,
            })
        })
        .filter(|worklog| (from..to).contains(&worklog.started.to_utc()))
        .collect())
}
