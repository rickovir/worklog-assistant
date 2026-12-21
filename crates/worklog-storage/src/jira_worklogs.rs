//! Worklogs sent to Jira and the entries they cover (ADR-0022, migration 0010).
//!
//! A worklog is saved **before** it is sent, so a crash or a lost answer never hides it:
//!
//! | State | Meaning |
//! |---|---|
//! | `pending` | Saved, about to be sent |
//! | `posted` | In Jira |
//! | `failed` | Not in Jira; its entries can be logged again |
//! | `unknown` | Perhaps in Jira. Never sent again until a check shows that it is not there |
//! | `removed` | Was in Jira and was removed through the app |
//!
//! A removal is marked **before** it is sent, too: the worklog goes from `posted` to
//! `unknown` and keeps Jira's id. So an `unknown` worklog with an id was in Jira and is
//! perhaps removed, and one without an id was perhaps never added. A check, or Jira's
//! answer, ends the first in `removed` or `posted` and the second in `posted` or `failed`.
//!
//! `pending`, `posted` and `unknown` worklogs are **live**: an entry is in at most one of
//! them, checked inside the write transaction that saves a worklog.

use std::fmt;

use chrono::{DateTime, NaiveDate, Utc};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use thiserror::Error;
use worklog_core::StoreError;
use worklog_correlation::AllocationId;

use crate::connection::{map_err, write};
use crate::convert::{from_millis, to_millis};
use crate::jira::JiraConnectionId;
use crate::store::SqliteStore;

/// Row id of a worklog sent to Jira.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct JiraWorklogId(pub i64);

/// Where a worklog stands (see the table in the module).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JiraWorklogState {
    /// Saved, about to be sent.
    Pending,
    /// In Jira.
    Posted,
    /// Not in Jira.
    Failed,
    /// Perhaps in Jira.
    Unknown,
    /// Removed from Jira through the app.
    Removed,
}

impl JiraWorklogState {
    fn parse(text: &str) -> Option<Self> {
        match text {
            "pending" => Some(Self::Pending),
            "posted" => Some(Self::Posted),
            "failed" => Some(Self::Failed),
            "unknown" => Some(Self::Unknown),
            "removed" => Some(Self::Removed),
            _ => None,
        }
    }
}

/// An approved entry as it was read for a draft.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JiraWorklogEntry {
    /// The entry.
    pub id: AllocationId,
    /// Its approval. Reopening clears it and approving again sets a new one, and an
    /// approved entry cannot be edited, so the same value means the same entry.
    pub approved_at: DateTime<Utc>,
}

/// A worklog to save before it is sent. `Debug` shows no work data.
pub struct NewJiraWorklog<'a> {
    /// The connection it is sent through.
    pub connection: JiraConnectionId,
    /// Its site. Checked, as the id can belong to a later connection.
    pub site: &'a str,
    /// `DEMO-12`.
    pub issue_key: &'a str,
    /// Local date of its entries.
    pub local_date: NaiveDate,
    /// The text sent as its start, with its UTC offset.
    pub started: &'a str,
    /// Time sent.
    pub seconds: i64,
    /// Comment sent.
    pub comment: &'a str,
    /// The entries it covers; at least one.
    pub entries: &'a [JiraWorklogEntry],
}

impl fmt::Debug for NewJiraWorklog<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NewJiraWorklog")
            .field("connection", &self.connection)
            .field("seconds", &self.seconds)
            .field("entries", &self.entries.len())
            .finish_non_exhaustive()
    }
}

/// A saved worklog, ready to be sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedJiraWorklog {
    /// Its row.
    pub id: JiraWorklogId,
    /// Random; goes to Jira with the worklog, to find it again.
    pub post_id: String,
}

/// How sending or checking a worklog ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JiraWorklogOutcome<'a> {
    /// It is in Jira, under this id.
    Posted {
        /// Jira's id.
        worklog_id: &'a str,
    },
    /// It is not in Jira.
    Failed,
    /// Nobody knows.
    Unknown,
    /// It was in Jira and is gone.
    Removed,
}

/// A stored worklog, with what is needed to check or remove it. `Debug` shows no work data.
#[derive(Clone, PartialEq, Eq)]
pub struct JiraWorklog {
    /// Row id.
    pub id: JiraWorklogId,
    /// `demo.atlassian.net`.
    pub site: String,
    /// The random id sent with it.
    pub post_id: String,
    /// `DEMO-12`.
    pub issue_key: String,
    /// Where it stands.
    pub state: JiraWorklogState,
    /// Jira's id, once it was in Jira for certain.
    pub worklog_id: Option<String>,
    /// When the state was last set.
    pub updated_at: DateTime<Utc>,
}

impl fmt::Debug for JiraWorklog {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JiraWorklog")
            .field("id", &self.id)
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

/// The live worklog an entry is in.
#[derive(Clone, PartialEq, Eq)]
pub struct JiraEntryMark {
    /// The entry.
    pub entry: AllocationId,
    /// The worklog.
    pub worklog: JiraWorklogId,
    /// Its ticket, `DEMO-12`.
    pub issue_key: String,
    /// Its state: pending, posted or unknown.
    pub state: JiraWorklogState,
    /// It was in Jira, and a removal was not confirmed. The state is unknown then.
    pub removing: bool,
    /// The entry was reopened or edited since it was sent.
    pub changed: bool,
    /// The site it went to.
    pub site: String,
    /// Local date of its entries.
    pub local_date: NaiveDate,
    /// Time sent.
    pub seconds: i64,
    /// How many entries it covers, this one included. Some may be gone since.
    pub entry_count: u32,
}

impl fmt::Debug for JiraEntryMark {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JiraEntryMark")
            .field("entry", &self.entry)
            .field("worklog", &self.worklog)
            .field("state", &self.state)
            .field("changed", &self.changed)
            .finish_non_exhaustive()
    }
}

/// Why a change to a worklog was refused. Nothing was changed.
#[derive(Debug, Error)]
pub enum JiraWorklogError {
    /// The connection was removed or replaced.
    #[error("the Jira connection has changed; draft again")]
    ConnectionChanged,
    /// An entry is gone, was reopened, or was approved again.
    #[error("an entry was reopened or changed since the draft; draft again")]
    EntryChanged,
    /// An entry is in a live worklog already.
    #[error("an entry is already logged to {issue_key}")]
    AlreadyLogged {
        /// That worklog's ticket.
        issue_key: String,
    },
    /// The worklog does not exist, or its outcome is already known.
    #[error("the outcome of this worklog is already known")]
    AlreadySettled,
    /// The worklog does not exist, or is not in Jira for certain.
    #[error("only a worklog that is in Jira can be removed")]
    NotPosted,
    /// The database failed.
    #[error(transparent)]
    Store(#[from] StoreError),
}

fn invalid(what: &str) -> StoreError {
    StoreError::InvalidData(format!("jira_worklogs: {what}"))
}

/// The first reason not to save a worklog with `new`'s entries.
fn refusal(
    tx: &Transaction<'_>,
    new: &NewJiraWorklog<'_>,
) -> Result<Option<JiraWorklogError>, StoreError> {
    let mut live = tx
        .prepare(
            "SELECT w.issue_key FROM jira_worklog_entries e
             JOIN jira_worklogs w ON w.id = e.jira_worklog_id
             WHERE e.allocation_id = ?1 AND w.state IN ('pending', 'posted', 'unknown')",
        )
        .map_err(map_err)?;
    let mut unchanged = tx
        .prepare(
            "SELECT 1 FROM allocations
             WHERE id = ?1 AND status = 'approved' AND approved_at = ?2 AND local_date = ?3",
        )
        .map_err(map_err)?;
    for entry in new.entries {
        // First: an entry reopened after it was logged is still logged.
        let issue_key = live
            .query_row([entry.id.0], |row| row.get(0))
            .optional()
            .map_err(map_err)?;
        if let Some(issue_key) = issue_key {
            return Ok(Some(JiraWorklogError::AlreadyLogged { issue_key }));
        }
        let same = unchanged
            .exists(params![
                entry.id.0,
                to_millis(entry.approved_at),
                new.local_date.to_string()
            ])
            .map_err(map_err)?;
        if !same {
            return Ok(Some(JiraWorklogError::EntryChanged));
        }
    }
    Ok(None)
}

fn insert(
    tx: &Transaction<'_>,
    new: &NewJiraWorklog<'_>,
    at: i64,
) -> Result<SavedJiraWorklog, StoreError> {
    // SQLite's generator is seeded by the operating system.
    let (id, post_id) = tx
        .query_row(
            "INSERT INTO jira_worklogs (connection_id, site, post_id, issue_key, local_date,
                 started, seconds, comment, state, created_at, updated_at)
             VALUES (?1, ?2, lower(hex(randomblob(16))), ?3, ?4, ?5, ?6, ?7, 'pending', ?8, ?8)
             RETURNING id, post_id",
            params![
                new.connection.0,
                new.site,
                new.issue_key,
                new.local_date.to_string(),
                new.started,
                new.seconds,
                new.comment,
                at,
            ],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(map_err)?;
    for entry in new.entries {
        tx.execute(
            "INSERT INTO jira_worklog_entries (jira_worklog_id, allocation_id, entry_updated_at)
             SELECT ?1, id, updated_at FROM allocations WHERE id = ?2",
            params![id, entry.id.0],
        )
        .map_err(map_err)?;
    }
    Ok(SavedJiraWorklog {
        id: JiraWorklogId(id),
        post_id,
    })
}

fn worklog_in(conn: &Connection, id: JiraWorklogId) -> Result<Option<JiraWorklog>, StoreError> {
    let row = conn
        .query_row(
            "SELECT site, post_id, issue_key, state, updated_at, worklog_id
             FROM jira_worklogs WHERE id = ?1",
            [id.0],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get::<_, String>(3)?,
                    from_millis(row.get(4)?)?,
                    row.get(5)?,
                ))
            },
        )
        .optional()
        .map_err(map_err)?;
    row.map(
        |(site, post_id, issue_key, state, updated_at, worklog_id)| {
            Ok(JiraWorklog {
                id,
                site,
                post_id,
                issue_key,
                state: JiraWorklogState::parse(&state).ok_or_else(|| invalid("state"))?,
                worklog_id,
                updated_at,
            })
        },
    )
    .transpose()
}

impl SqliteStore {
    /// Saves a worklog as `pending`, with a new random post id. Send it only after this
    /// has returned.
    ///
    /// # Errors
    /// [`JiraWorklogError::AlreadyLogged`] when an entry is in a live worklog,
    /// [`JiraWorklogError::EntryChanged`] when one is no longer approved as it was read,
    /// [`JiraWorklogError::ConnectionChanged`], and backend failures. Nothing is saved.
    pub fn save_jira_worklog(
        &mut self,
        new: &NewJiraWorklog<'_>,
        at: DateTime<Utc>,
    ) -> Result<SavedJiraWorklog, JiraWorklogError> {
        if new.entries.is_empty() {
            return Err(invalid("no entries").into());
        }
        let options = self.options;
        // A refusal commits a transaction that wrote nothing.
        write(&mut self.conn, options, |tx| {
            let connected = tx
                .prepare("SELECT 1 FROM jira_connections WHERE id = ?1 AND site = ?2")
                .and_then(|mut same| same.exists(params![new.connection.0, new.site]))
                .map_err(map_err)?;
            if !connected {
                return Ok(Err(JiraWorklogError::ConnectionChanged));
            }
            if let Some(refused) = refusal(tx, new)? {
                return Ok(Err(refused));
            }
            insert(tx, new, to_millis(at)).map(Ok)
        })?
    }

    /// Marks a `posted` worklog as about to be removed: it becomes `unknown`, keeps Jira's
    /// id and stays live. Send the removal only after this has returned, then settle it.
    ///
    /// # Errors
    /// [`JiraWorklogError::NotPosted`] unless it is `posted`, and backend failures.
    pub fn start_removing_jira_worklog(
        &mut self,
        id: JiraWorklogId,
        at: DateTime<Utc>,
    ) -> Result<(), JiraWorklogError> {
        let options = self.options;
        let changed = write(&mut self.conn, options, |tx| {
            tx.execute(
                "UPDATE jira_worklogs SET state = 'unknown', updated_at = ?2
                 WHERE id = ?1 AND state = 'posted'",
                params![id.0, to_millis(at)],
            )
            .map_err(map_err)
        })?;
        if changed == 0 {
            return Err(JiraWorklogError::NotPosted);
        }
        Ok(())
    }

    /// Records how sending, removing or checking a worklog ended. `http_status` is Jira's
    /// answer; `None` keeps the one stored. Jira's id is kept once it is known.
    ///
    /// # Errors
    /// [`JiraWorklogError::AlreadySettled`] unless it is `pending` or `unknown`; also for
    /// [`JiraWorklogOutcome::Failed`] when it was in Jira, and for
    /// [`JiraWorklogOutcome::Removed`] when that is not known. And backend failures.
    pub fn settle_jira_worklog(
        &mut self,
        id: JiraWorklogId,
        outcome: JiraWorklogOutcome<'_>,
        http_status: Option<u16>,
        at: DateTime<Utc>,
    ) -> Result<(), JiraWorklogError> {
        let (state, worklog_id) = match outcome {
            JiraWorklogOutcome::Posted { worklog_id } => ("posted", Some(worklog_id)),
            JiraWorklogOutcome::Failed => ("failed", None),
            JiraWorklogOutcome::Unknown => ("unknown", None),
            JiraWorklogOutcome::Removed => ("removed", None),
        };
        let options = self.options;
        let changed = write(&mut self.conn, options, |tx| {
            tx.execute(
                "UPDATE jira_worklogs SET state = ?2, worklog_id = coalesce(?3, worklog_id),
                     http_status = coalesce(?4, http_status), updated_at = ?5
                 WHERE id = ?1 AND state IN ('pending', 'unknown')
                   AND (?2 <> 'failed' OR worklog_id IS NULL)
                   AND (?2 <> 'removed' OR worklog_id IS NOT NULL)",
                params![id.0, state, worklog_id, http_status, to_millis(at)],
            )
            .map_err(map_err)
        })?;
        if changed == 0 {
            return Err(JiraWorklogError::AlreadySettled);
        }
        Ok(())
    }

    /// Turns every `pending` worklog into `unknown`, and returns how many. For the start of
    /// the app: nothing is being sent then, so it was closed or crashed while sending.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure.
    pub fn mark_interrupted_jira_worklogs(
        &mut self,
        at: DateTime<Utc>,
    ) -> Result<usize, StoreError> {
        let options = self.options;
        write(&mut self.conn, options, |tx| {
            tx.execute(
                "UPDATE jira_worklogs SET state = 'unknown', updated_at = ?1
                 WHERE state = 'pending'",
                [to_millis(at)],
            )
            .map_err(map_err)
        })
    }

    /// A stored worklog.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure or invalid stored data.
    pub fn jira_worklog(&self, id: JiraWorklogId) -> Result<Option<JiraWorklog>, StoreError> {
        worklog_in(&self.conn, id)
    }

    /// The live worklogs of `entries`, at most one for each; entries that are not logged
    /// have none.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure or invalid stored data.
    pub fn jira_entry_marks(
        &self,
        entries: &[AllocationId],
    ) -> Result<Vec<JiraEntryMark>, StoreError> {
        let mut statement = self
            .conn
            .prepare(
                "SELECT w.id, w.issue_key, w.state, a.updated_at IS NOT e.entry_updated_at,
                        w.worklog_id IS NOT NULL, w.site, w.local_date, w.seconds,
                        (SELECT count(*) FROM jira_worklog_entries o
                         WHERE o.jira_worklog_id = w.id)
                 FROM jira_worklog_entries e
                 JOIN jira_worklogs w ON w.id = e.jira_worklog_id
                 LEFT JOIN allocations a ON a.id = e.allocation_id
                 WHERE e.allocation_id = ?1 AND w.state IN ('pending', 'posted', 'unknown')",
            )
            .map_err(map_err)?;
        let mut marks = Vec::new();
        for &entry in entries {
            let row = statement
                .query_row([entry.0], |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get::<_, String>(2)?,
                        row.get(3)?,
                        row.get::<_, bool>(4)?,
                        row.get(5)?,
                        row.get::<_, String>(6)?,
                        row.get(7)?,
                        row.get(8)?,
                    ))
                })
                .optional()
                .map_err(map_err)?;
            if let Some((id, issue_key, state, changed, in_jira, site, date, seconds, count)) = row
            {
                let state = JiraWorklogState::parse(&state).ok_or_else(|| invalid("state"))?;
                marks.push(JiraEntryMark {
                    entry,
                    worklog: JiraWorklogId(id),
                    issue_key,
                    state,
                    removing: in_jira && state == JiraWorklogState::Unknown,
                    changed,
                    site,
                    local_date: date.parse().map_err(|_| invalid("local_date"))?,
                    seconds,
                    entry_count: count,
                });
            }
        }
        Ok(marks)
    }
}
