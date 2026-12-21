//! Posting the reviewed worklogs to Jira, removing one again, and checking one whose outcome
//! is unknown (ADR-0022, "Never posting twice" and "Removing a posted worklog"). The only
//! part of the app that changes anything in Jira: it adds worklogs, and removes those it
//! added.
//!
//! Each worklog is saved as `pending`, sent once, and settled:
//!
//! - The webview names rows of the open draft and brings their comments. Dates, starts and
//!   times come from [`Drafting`], which took them from your approved entries.
//! - Saving is refused when an entry is logged already or is no longer the approved entry
//!   that was read. That is checked in the same write transaction.
//! - Without a clear answer the worklog is `unknown`. Nothing sends it again;
//!   [`check_worklog`] looks for its post id in Jira.
//! - The first answer that the rest would share (sign-in, rate limit, no connection) and
//!   the first unclear one end the batch.
//! - A removal names the app's own row, never a ticket or an id of Jira. The row is
//!   `unknown` from before the request until its outcome is clear, so its entries stay
//!   locked.
//!
//! No database connection is open during a request. Logs hold counts and durations only.

use std::collections::BTreeMap;
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use chrono::{DateTime, NaiveDate, NaiveTime, TimeDelta, Utc};
use serde::Serialize;
use tauri::State;
use tauri::ipc::Channel;
use worklog_correlation::AllocationId;
use worklog_jira::{
    JiraApi, JiraError, NewWorklog, Removal, WriteError, check_account, find_worklog, has_worklog,
    own_worklogs, post_worklog, remove_worklog as remove_in_jira,
};
use worklog_storage::{
    JiraConnection, JiraWorklog, JiraWorklogError, JiraWorklogId, JiraWorklogOutcome,
    JiraWorklogState, NewJiraWorklog, SavedJiraWorklog,
};

use crate::commands::{blocking, open};
use crate::drafting::{DraftConnection, Drafting, RowComment, RowToPost};
use crate::error::CommandError;
use crate::jira::{Outside, jira_error, with_client, with_outside};
use crate::state::AppState;

/// How long after an unclear outcome "not there" is not yet believed: Jira may still be
/// working on the request.
const SETTLE_TIME: TimeDelta = TimeDelta::minutes(1);

const NOT_CONFIRMED: &str = "Jira did not confirm this worklog, so it may or may not be \
                             there. Use Check in Jira before logging this time again.";

const REMOVAL_NOT_CONFIRMED: &str = "Jira did not confirm the removal, so the worklog may or \
                                     may not still be there. Use Check in Jira before \
                                     logging this time again.";

const NOT_SAVED: &str = "The app could not save what Jira answered. Use Check in Jira before \
                         logging this time again.";

/// What became of one worklog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ResultState {
    /// In Jira.
    Posted,
    /// Not in Jira.
    Failed,
    /// Perhaps in Jira.
    Unknown,
    /// It was never sent.
    NotSent,
    /// It was in Jira and is gone.
    Removed,
}

/// The result of one row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PostedRow {
    date: NaiveDate,
    ticket_key: String,
    state: ResultState,
    /// Why, unless it was posted.
    message: Option<String>,
    /// Names the saved worklog in [`check_worklog`]; `None` when it was not saved.
    worklog_id: Option<i64>,
}

/// The result of checking or removing a worklog.
#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckedWorklog {
    state: ResultState,
    message: Option<String>,
}

/// Where an entry is logged.
#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorklogMark {
    entry_id: i64,
    worklog_id: i64,
    ticket_key: String,
    /// `false` while its outcome is unknown.
    confirmed: bool,
    /// It was in Jira, and its removal was not confirmed.
    removing: bool,
    /// The entry was reopened or changed since.
    changed: bool,
    site: String,
    date: NaiveDate,
    seconds: i64,
    /// Entries in this worklog, also those that are gone since.
    entry_count: u32,
}

/// Time you already have on a row's ticket on that day.
#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoggedTime {
    date: NaiveDate,
    ticket_key: String,
    seconds: i64,
}

// ----- posting -------------------------------------------------------------------------------

/// One row's result, and whether it keeps the rows after it from being sent.
struct Sent {
    state: ResultState,
    message: Option<String>,
    worklog_id: Option<i64>,
    ends_batch: bool,
}

impl Sent {
    const fn not_sent(message: String, ends_batch: bool) -> Self {
        Self {
            state: ResultState::NotSent,
            message: Some(message),
            worklog_id: None,
            ends_batch,
        }
    }
}

/// Whether the next worklog would fail in the same way.
const fn is_shared(err: &JiraError) -> bool {
    matches!(
        err,
        JiraError::Unauthorized
            | JiraError::MissingScope { .. }
            | JiraError::Forbidden
            | JiraError::WorklogForbidden
            | JiraError::RateLimited { .. }
            | JiraError::Http(_)
    )
}

fn save(
    db: &Path,
    connection: &JiraConnection,
    row: &RowToPost,
) -> Result<SavedJiraWorklog, (CommandError, bool)> {
    let new = NewJiraWorklog {
        connection: connection.id,
        site: &connection.site,
        issue_key: &row.row.ticket_key,
        local_date: row.row.date,
        started: &row.row.started,
        seconds: row.row.seconds,
        comment: &row.comment,
        entries: &row.entries,
    };
    let mut store = open(db).map_err(|err| (err, true))?;
    store.save_jira_worklog(&new, Utc::now()).map_err(|err| {
        let is_shared = matches!(
            err,
            JiraWorklogError::Store(_) | JiraWorklogError::ConnectionChanged
        );
        (err.into(), is_shared)
    })
}

fn settle(
    db: &Path,
    id: JiraWorklogId,
    outcome: JiraWorklogOutcome<'_>,
    http_status: Option<u16>,
) -> Result<(), CommandError> {
    Ok(open(db)?.settle_jira_worklog(id, outcome, http_status, Utc::now())?)
}

/// Saves, sends and settles one worklog.
fn post_row(
    db: &Path,
    outside: &Outside<'_>,
    api: &JiraApi<'_>,
    connection: &JiraConnection,
    row: &RowToPost,
) -> Sent {
    let saved = match save(db, connection, row) {
        Ok(saved) => saved,
        Err((err, ends_batch)) => return Sent::not_sent(err.to_string(), ends_batch),
    };
    // From here on the worklog stays locked unless Jira is known not to have it.
    let result = post_worklog(
        api,
        outside.writer,
        &NewWorklog {
            issue_key: &row.row.ticket_key,
            started: &row.row.started,
            seconds: row.row.seconds,
            comment: &row.comment,
            post_id: &saved.post_id,
        },
    );
    let (outcome, status, state, message, ends_batch) = match &result {
        Ok(worklog_id) => (
            JiraWorklogOutcome::Posted { worklog_id },
            Some(201),
            ResultState::Posted,
            None,
            false,
        ),
        Err(WriteError::NotDone { error, status }) => (
            JiraWorklogOutcome::Failed,
            *status,
            ResultState::Failed,
            Some(error.to_string()),
            is_shared(error),
        ),
        Err(WriteError::Unknown { status }) => (
            JiraWorklogOutcome::Unknown,
            *status,
            ResultState::Unknown,
            Some(NOT_CONFIRMED.to_owned()),
            true,
        ),
    };
    let sent = Sent {
        state,
        message,
        worklog_id: Some(saved.id.0),
        ends_batch,
    };
    match settle(db, saved.id, outcome, status) {
        Ok(()) => sent,
        // Still pending in the database, so it stays locked until a check.
        Err(err) => {
            tracing::error!(error = %err, "could not save the outcome of a worklog");
            Sent {
                state: ResultState::Unknown,
                message: Some(NOT_SAVED.to_owned()),
                ends_batch: true,
                ..sent
            }
        }
    }
}

/// Posts the chosen rows of the open draft, one at a time, and reports each result as it
/// comes. Nothing is saved or sent when a row cannot be used or the sign-in fails.
fn post(
    db: &Path,
    outside: &Outside<'_>,
    drafting: &Drafting,
    id: u64,
    chosen: &[RowComment],
    mut report: impl FnMut(&PostedRow),
) -> Result<Vec<PostedRow>, CommandError> {
    let _posting = drafting.start_posting()?;
    let to_post = drafting.to_post(id, chosen)?;
    let started = Instant::now();
    let results = with_client(db, outside, |api, connection| {
        if DraftConnection::from(connection) != to_post.connection {
            return Err(JiraWorklogError::ConnectionChanged.into());
        }
        check_account(api).map_err(jira_error)?;
        let mut results = Vec::with_capacity(to_post.rows.len());
        let mut ended = false;
        for row in &to_post.rows {
            let sent = if ended {
                Sent::not_sent(
                    "Not sent, because an earlier worklog did not get through.".to_owned(),
                    true,
                )
            } else if drafting.is_stopped() {
                Sent::not_sent("Not sent: you stopped before it.".to_owned(), false)
            } else {
                post_row(db, outside, api, connection, row)
            };
            ended = sent.ends_batch;
            let result = PostedRow {
                date: row.row.date,
                ticket_key: row.row.ticket_key.clone(),
                state: sent.state,
                message: sent.message,
                worklog_id: sent.worklog_id,
            };
            report(&result);
            results.push(result);
        }
        Ok(results)
    })?;
    let count = |state| results.iter().filter(|r| r.state == state).count();
    tracing::info!(
        duration_ms = started.elapsed().as_millis(),
        posted = count(ResultState::Posted),
        failed = count(ResultState::Failed),
        unknown = count(ResultState::Unknown),
        not_sent = count(ResultState::NotSent),
        "posted worklogs"
    );
    Ok(results)
}

// ----- checking and removing -----------------------------------------------------------------

fn checked(state: ResultState, message: Option<&str>) -> CheckedWorklog {
    CheckedWorklog {
        state,
        message: message.map(str::to_owned),
    }
}

fn stored(db: &Path, id: JiraWorklogId) -> Result<JiraWorklog, CommandError> {
    open(db)?
        .jira_worklog(id)?
        .ok_or_else(|| CommandError::InvalidInput("This worklog does not exist.".to_owned()))
}

/// Refuses a worklog of another site. A connection id would not do: SQLite gives the id of
/// a removed connection to the next one.
fn same_site(worklog: &JiraWorklog, connection: &JiraConnection) -> Result<(), CommandError> {
    if connection.site == worklog.site {
        return Ok(());
    }
    Err(CommandError::InvalidInput(format!(
        "This worklog was sent to {}, which is not the connected Jira site.",
        worklog.site
    )))
}

/// Removes one posted worklog from Jira, which frees its entries. An error means that
/// nothing was removed; `Unknown` that nobody knows.
fn remove(
    db: &Path,
    outside: &Outside<'_>,
    drafting: &Drafting,
    id: JiraWorklogId,
) -> Result<CheckedWorklog, CommandError> {
    let _posting = drafting.start_posting()?;
    let started = Instant::now();
    let worklog = stored(db, id)?;
    let worklog_id = match (worklog.state, &worklog.worklog_id) {
        (JiraWorklogState::Posted, Some(worklog_id)) => worklog_id,
        _ => return Err(JiraWorklogError::NotPosted.into()),
    };
    let result = with_client(db, outside, |api, connection| {
        same_site(&worklog, connection)?;
        check_account(api).map_err(jira_error)?;
        // From here on it is unknown, also when the app dies while it waits.
        open(db)?.start_removing_jira_worklog(id, Utc::now())?;
        Ok(remove_in_jira(
            api,
            outside.writer,
            &worklog.issue_key,
            worklog_id,
        ))
    })?;
    let (outcome, status) = match &result {
        Ok(Removal::Removed) => (JiraWorklogOutcome::Removed, Some(204)),
        Ok(Removal::AlreadyGone) => (JiraWorklogOutcome::Removed, Some(404)),
        Err(WriteError::NotDone { status, .. }) => {
            (JiraWorklogOutcome::Posted { worklog_id }, *status)
        }
        Err(WriteError::Unknown { status }) => (JiraWorklogOutcome::Unknown, *status),
    };
    tracing::info!(
        duration_ms = started.elapsed().as_millis(),
        removed = result.is_ok(),
        unknown = matches!(result, Err(WriteError::Unknown { .. })),
        "asked Jira to remove a worklog"
    );
    if let Err(err) = settle(db, id, outcome, status) {
        // Still unknown in the database, so it stays locked until a check.
        tracing::error!(error = %err, "could not save the outcome of a removal");
        return Ok(checked(ResultState::Unknown, Some(NOT_SAVED)));
    }
    match result {
        Ok(Removal::Removed) => Ok(checked(ResultState::Removed, None)),
        Ok(Removal::AlreadyGone) => Ok(CheckedWorklog {
            state: ResultState::Removed,
            message: Some(already_gone(&worklog.issue_key)),
        }),
        Err(WriteError::NotDone { error, .. }) => Err(jira_error(error)),
        Err(WriteError::Unknown { .. }) => {
            Ok(checked(ResultState::Unknown, Some(REMOVAL_NOT_CONFIRMED)))
        }
    }
}

fn already_gone(issue_key: &str) -> String {
    format!(
        "The worklog was no longer on {issue_key}. If someone moved it to another ticket, it is \
         still in Jira there; look before you log this time again."
    )
}

/// Looks in Jira whether a worklog is gone whose removal was not confirmed. Still there
/// means posted again, but only [`SETTLE_TIME`] after the removal was sent.
fn check_removal(
    db: &Path,
    outside: &Outside<'_>,
    worklog: &JiraWorklog,
    worklog_id: &str,
    now: DateTime<Utc>,
) -> Result<CheckedWorklog, CommandError> {
    let there = with_client(db, outside, |api, connection| {
        same_site(worklog, connection)?;
        has_worklog(api, &worklog.issue_key, worklog_id).map_err(jira_error)
    })?;
    tracing::info!(there, "checked a removal");
    if !there {
        settle(db, worklog.id, JiraWorklogOutcome::Removed, None)?;
        return Ok(checked(ResultState::Removed, None));
    }
    if now - worklog.updated_at < SETTLE_TIME {
        return Ok(checked(
            ResultState::Unknown,
            Some(
                "It is still in Jira, but Jira may still be removing it. Check again in a \
                 minute.",
            ),
        ));
    }
    settle(
        db,
        worklog.id,
        JiraWorklogOutcome::Posted { worklog_id },
        None,
    )?;
    Ok(checked(
        ResultState::Posted,
        Some("It is still in Jira. You can remove it again."),
    ))
}

/// Looks in Jira for a worklog whose outcome is unknown. Not found frees its entries, but
/// only [`SETTLE_TIME`] after it was sent.
fn check(
    db: &Path,
    outside: &Outside<'_>,
    drafting: &Drafting,
    id: JiraWorklogId,
    now: DateTime<Utc>,
) -> Result<CheckedWorklog, CommandError> {
    let _posting = drafting.start_posting()?;
    let worklog = stored(db, id)?;
    match worklog.state {
        JiraWorklogState::Pending | JiraWorklogState::Unknown => {}
        JiraWorklogState::Posted => return Ok(checked(ResultState::Posted, None)),
        JiraWorklogState::Failed => return Ok(checked(ResultState::Failed, None)),
        JiraWorklogState::Removed => return Ok(checked(ResultState::Removed, None)),
    }
    if let Some(worklog_id) = &worklog.worklog_id {
        return check_removal(db, outside, &worklog, worklog_id, now);
    }
    let found = with_client(db, outside, |api, connection| {
        same_site(&worklog, connection)?;
        find_worklog(api, &worklog.issue_key, &worklog.post_id).map_err(jira_error)
    })?;
    tracing::info!(found = found.is_some(), "checked a worklog");
    if let Some(worklog_id) = &found {
        settle(db, id, JiraWorklogOutcome::Posted { worklog_id }, None)?;
        return Ok(checked(ResultState::Posted, None));
    }
    if now - worklog.updated_at < SETTLE_TIME {
        return Ok(checked(
            ResultState::Unknown,
            Some(
                "It is not in Jira yet, but Jira may still be working on it. Check again in a \
                 minute.",
            ),
        ));
    }
    settle(db, id, JiraWorklogOutcome::Failed, None)?;
    Ok(checked(
        ResultState::Failed,
        Some("It is not in Jira. You can log this time again."),
    ))
}

// ----- what is logged already ----------------------------------------------------------------

type Day = Range<DateTime<Utc>>;

/// The whole day of `started` in its own UTC offset.
fn day_of(started: &str) -> Option<Day> {
    let start = DateTime::parse_from_str(started, "%Y-%m-%dT%H:%M:%S%.f%z").ok()?;
    let midnight = start.with_time(NaiveTime::MIN).single()?.to_utc();
    Some(midnight..midnight + TimeDelta::days(1))
}

/// Time you already have in Jira on the chosen rows' tickets and days, however it was
/// logged. Rows without any are left out.
fn logged_time(
    db: &Path,
    outside: &Outside<'_>,
    drafting: &Drafting,
    id: u64,
    chosen: &[RowComment],
) -> Result<Vec<LoggedTime>, CommandError> {
    let to_post = drafting.to_post(id, chosen)?;
    let mut tickets: BTreeMap<&str, Vec<(NaiveDate, Day)>> = BTreeMap::new();
    for RowToPost { row, .. } in &to_post.rows {
        let day = day_of(&row.started)
            .ok_or_else(|| CommandError::Internal("a draft row has no start".to_owned()))?;
        let days = tickets.entry(&row.ticket_key).or_default();
        days.push((row.date, day));
    }
    with_client(db, outside, |api, connection| {
        let mut logged = Vec::new();
        for (ticket_key, days) in &tickets {
            let from = days.iter().map(|(_, day)| day.start).min();
            let to = days.iter().map(|(_, day)| day.end).max();
            let (Some(from), Some(to)) = (from, to) else {
                continue;
            };
            let own = own_worklogs(api, ticket_key, &connection.account_id, from, to)
                .map_err(jira_error)?;
            for (date, day) in days {
                let seconds: i64 = own
                    .iter()
                    .filter(|worklog| day.contains(&worklog.started.to_utc()))
                    .map(|worklog| worklog.seconds)
                    .sum();
                if seconds > 0 {
                    logged.push(LoggedTime {
                        date: *date,
                        ticket_key: (*ticket_key).to_owned(),
                        seconds,
                    });
                }
            }
        }
        Ok(logged)
    })
}

fn marks(db: &Path, entry_ids: &[i64]) -> Result<Vec<WorklogMark>, CommandError> {
    let ids: Vec<AllocationId> = entry_ids.iter().copied().map(AllocationId).collect();
    Ok(open(db)?
        .jira_entry_marks(&ids)?
        .into_iter()
        .map(|mark| WorklogMark {
            entry_id: mark.entry.0,
            worklog_id: mark.worklog.0,
            ticket_key: mark.issue_key,
            confirmed: mark.state == JiraWorklogState::Posted,
            removing: mark.removing,
            changed: mark.changed,
            site: mark.site,
            date: mark.local_date,
            seconds: mark.seconds,
            entry_count: mark.entry_count,
        })
        .collect())
}

// ----- commands ------------------------------------------------------------------------------

/// Where these entries are logged; those that are not have no mark. Asks Jira nothing.
#[tauri::command]
pub async fn get_worklog_marks(
    state: State<'_, AppState>,
    entry_ids: Vec<i64>,
) -> Result<Vec<WorklogMark>, CommandError> {
    let db = state.db_path.clone();
    blocking(move || marks(&db, &entry_ids)).await
}

/// Time you already have on the tickets and days of these rows. Only reads from Jira.
#[tauri::command]
pub async fn find_logged_time(
    state: State<'_, AppState>,
    id: u64,
    rows: Vec<RowComment>,
) -> Result<Vec<LoggedTime>, CommandError> {
    let (db, drafting) = (state.db_path.clone(), Arc::clone(&state.drafting));
    blocking(move || with_outside(|outside| logged_time(&db, outside, &drafting, id, &rows))).await
}

/// Posts these rows of the draft `id` to Jira, one at a time, after you confirmed them.
/// `onResult` gets each result as it comes; all of them are returned at the end.
#[tauri::command]
pub async fn post_worklogs(
    state: State<'_, AppState>,
    id: u64,
    rows: Vec<RowComment>,
    on_result: Channel<PostedRow>,
) -> Result<Vec<PostedRow>, CommandError> {
    let (db, drafting) = (state.db_path.clone(), Arc::clone(&state.drafting));
    blocking(move || {
        with_outside(|outside| {
            post(&db, outside, &drafting, id, &rows, |result| {
                // The window may be gone; the results are in the database either way.
                let _ = on_result.send(result.clone());
            })
        })
    })
    .await
}

/// Ends a running batch after the worklog that is being sent.
#[tauri::command]
pub async fn stop_posting(state: State<'_, AppState>) -> Result<(), CommandError> {
    state.drafting.stop_posting();
    Ok(())
}

/// Looks in Jira whether a worklog with an unknown outcome is there.
#[tauri::command]
pub async fn check_worklog(
    state: State<'_, AppState>,
    worklog_id: i64,
) -> Result<CheckedWorklog, CommandError> {
    let (db, drafting) = (state.db_path.clone(), Arc::clone(&state.drafting));
    blocking(move || {
        let id = JiraWorklogId(worklog_id);
        with_outside(|outside| check(&db, outside, &drafting, id, Utc::now()))
    })
    .await
}

/// Removes one worklog the app posted from Jira, after you confirmed it. It is named by the
/// app's own row, so nothing else can be removed.
#[tauri::command]
pub async fn remove_worklog(
    state: State<'_, AppState>,
    worklog_id: i64,
) -> Result<CheckedWorklog, CommandError> {
    let (db, drafting) = (state.db_path.clone(), Arc::clone(&state.drafting));
    blocking(move || {
        with_outside(|outside| remove(&db, outside, &drafting, JiraWorklogId(worklog_id)))
    })
    .await
}

#[cfg(test)]
#[path = "posting_tests.rs"]
mod tests;
