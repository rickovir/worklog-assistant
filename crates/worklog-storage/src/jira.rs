//! The Jira connection and its token (ADR-0022, migration 0010).
//!
//! There is at most one connection. Its row holds the site, the account and the ticket
//! query; the token lives in the [`CredentialStore`] (ADR-0012). The row and the token
//! change together inside one write transaction, which also keeps two processes from
//! adding or replacing at the same time:
//!
//! - **Add:** the token is written, then the row. If the row cannot be stored, the token
//!   is deleted again.
//! - **Replace:** the row is changed, then the token is overwritten. If the change cannot
//!   be committed, the earlier token is put back.
//! - **Remove:** the token is deleted first, then the row. If the token cannot be deleted,
//!   nothing is removed. Worklogs stay, with their site.
//! - A crash between the two steps leaves at worst a token without a row, which
//!   [`SqliteStore::delete_leftover_jira_tokens`] deletes.

use std::fmt;

use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use thiserror::Error;
use worklog_core::StoreError;
use worklog_credentials::{
    CredentialError, CredentialName, CredentialProvider, CredentialStore, Secret,
};

use crate::connection::{map_err, write};
use crate::convert::{from_millis, to_millis};
use crate::store::SqliteStore;

/// Row id of the Jira connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct JiraConnectionId(pub i64);

/// How the connection's token was created.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JiraAuthKind {
    /// With scopes; requests need the site's cloud ID.
    Scoped,
    /// Without scopes.
    Classic,
}

impl JiraAuthKind {
    /// `scoped` or `classic`, as stored.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Scoped => "scoped",
            Self::Classic => "classic",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text {
            "scoped" => Some(Self::Scoped),
            "classic" => Some(Self::Classic),
            _ => None,
        }
    }
}

/// The stored connection. `Debug` does not print the email address.
#[derive(Clone, PartialEq, Eq)]
pub struct JiraConnection {
    /// Row id.
    pub id: JiraConnectionId,
    /// `demo.atlassian.net`.
    pub site: String,
    /// The site's cloud ID, when known.
    pub cloud_id: Option<String>,
    /// The kind of token.
    pub auth_kind: JiraAuthKind,
    /// Atlassian account ID the token belongs to.
    pub account_id: String,
    /// Name shown in Jira; may be empty.
    pub account_name: String,
    /// Email address the token signs in with.
    pub email: String,
    /// Name of the token in the credential store.
    pub credential_name: CredentialName,
    /// Ticket query (JQL).
    pub jql: String,
    /// When it was added.
    pub created_at: DateTime<Utc>,
}

impl fmt::Debug for JiraConnection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JiraConnection")
            .field("id", &self.id)
            .field("site", &self.site)
            .field("auth_kind", &self.auth_kind)
            .field("credential_name", &self.credential_name)
            .field("created_at", &self.created_at)
            .finish_non_exhaustive()
    }
}

/// A token and what Jira said about it when it was checked.
#[derive(Debug)]
pub struct JiraToken<'a> {
    /// The token.
    pub secret: &'a Secret,
    /// How it was created.
    pub auth_kind: JiraAuthKind,
    /// The site's cloud ID; required for [`JiraAuthKind::Scoped`].
    pub cloud_id: Option<&'a str>,
    /// Atlassian account ID it belongs to.
    pub account_id: &'a str,
    /// Name shown in Jira; may be empty.
    pub account_name: &'a str,
}

/// A connection to add. `Debug` does not print the email address.
pub struct NewJiraConnection<'a> {
    /// `demo.atlassian.net`, also the connection id in the credential name.
    pub site: &'a str,
    /// Email address the token signs in with.
    pub email: &'a str,
    /// Ticket query (JQL).
    pub jql: &'a str,
    /// The checked token.
    pub token: JiraToken<'a>,
}

impl fmt::Debug for NewJiraConnection<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NewJiraConnection")
            .field("site", &self.site)
            .finish_non_exhaustive()
    }
}

/// Why a change to the Jira connection was refused.
#[derive(Debug, Error)]
pub enum JiraConnectionError {
    /// There is a connection already.
    #[error("a Jira site is already connected; remove it before connecting another one")]
    AlreadyConnected,
    /// The connection does not exist (it may have been removed meanwhile).
    #[error("the Jira connection no longer exists")]
    NotFound,
    /// The token belongs to another account than the connection.
    #[error(
        "this token belongs to another Jira account than the connected one; to change the \
         account, remove the connection and connect again"
    )]
    OtherAccount,
    /// The credential store or the database failed.
    #[error(transparent)]
    Store(#[from] StoreError),
}

fn credential_error(err: CredentialError) -> StoreError {
    StoreError::Backend(Box::new(err))
}

fn invalid(what: &str) -> StoreError {
    StoreError::InvalidData(format!("jira_connections: {what}"))
}

fn connection_in(conn: &Connection) -> Result<Option<JiraConnection>, StoreError> {
    let row = conn
        .query_row(
            "SELECT id, site, cloud_id, auth_kind, account_id, account_name, email,
                    credential_name, jql, created_at
             FROM jira_connections ORDER BY id LIMIT 1",
            [],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, String>(7)?,
                    row.get::<_, String>(8)?,
                    from_millis(row.get(9)?)?,
                ))
            },
        )
        .optional()
        .map_err(map_err)?;
    let Some((id, site, cloud_id, kind, account_id, account_name, email, name, jql, created_at)) =
        row
    else {
        return Ok(None);
    };
    Ok(Some(JiraConnection {
        id: JiraConnectionId(id),
        site,
        cloud_id,
        auth_kind: JiraAuthKind::parse(&kind).ok_or_else(|| invalid("auth_kind"))?,
        account_id,
        account_name,
        email,
        credential_name: CredentialName::parse(&name)
            .ok()
            .filter(|name| name.provider() == CredentialProvider::Jira)
            .ok_or_else(|| invalid("credential_name"))?,
        jql,
        created_at,
    }))
}

/// The connection `id`, inside a write transaction.
fn required_in(
    tx: &Transaction<'_>,
    id: JiraConnectionId,
) -> Result<JiraConnection, JiraConnectionError> {
    connection_in(tx)?
        .filter(|connection| connection.id == id)
        .ok_or(JiraConnectionError::NotFound)
}

/// Runs `op` in a write transaction that is rolled back when `op` refuses the change.
fn jira_write<T>(
    store: &mut SqliteStore,
    mut op: impl FnMut(&Transaction<'_>) -> Result<T, JiraConnectionError>,
) -> Result<T, JiraConnectionError> {
    let options = store.options;
    let mut refused = None;
    let result = write(&mut store.conn, options, |tx| {
        refused = None;
        op(tx).map_err(|err| match err {
            JiraConnectionError::Store(err) => err,
            other => {
                let message = other.to_string();
                refused = Some(other);
                StoreError::InvalidData(message)
            }
        })
    });
    result.map_err(|err| refused.unwrap_or(JiraConnectionError::Store(err)))
}

impl SqliteStore {
    /// The Jira connection, if there is one.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure or invalid stored data.
    pub fn jira_connection(&self) -> Result<Option<JiraConnection>, StoreError> {
        connection_in(&self.conn)
    }

    /// Adds the Jira connection with its token.
    ///
    /// # Errors
    /// [`JiraConnectionError::AlreadyConnected`], which leaves the existing token alone;
    /// [`JiraConnectionError::Store`] when the credential store or the database fails, in
    /// which case nothing is left behind.
    pub fn add_jira_connection(
        &mut self,
        credentials: &mut dyn CredentialStore,
        new: &NewJiraConnection<'_>,
        at: DateTime<Utc>,
    ) -> Result<JiraConnectionId, JiraConnectionError> {
        let name = CredentialName::new(CredentialProvider::Jira, new.site)
            .map_err(|err| StoreError::InvalidData(err.to_string()))?;
        let mut written = false;
        let result = jira_write(self, |tx| {
            if connection_in(tx)?.is_some() {
                return Err(JiraConnectionError::AlreadyConnected);
            }
            credentials
                .put(&name, Some(new.email), new.token.secret)
                .map_err(credential_error)?;
            written = true;
            tx.execute(
                "INSERT INTO jira_connections (site, cloud_id, auth_kind, account_id,
                     account_name, email, credential_name, jql, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    new.site,
                    new.token.cloud_id,
                    new.token.auth_kind.as_str(),
                    new.token.account_id,
                    new.token.account_name,
                    new.email,
                    name.as_str(),
                    new.jql,
                    to_millis(at),
                ],
            )
            .map_err(map_err)?;
            Ok(JiraConnectionId(tx.last_insert_rowid()))
        });
        match &result {
            Ok(id) => tracing::info!(connection = id.0, "added Jira connection"),
            Err(_) if written => {
                // Another process may have connected the same site in between; then the
                // stored token is its own.
                let in_use = self
                    .jira_connection()
                    .ok()
                    .flatten()
                    .is_some_and(|connection| connection.credential_name == name);
                if !in_use && let Err(cleanup) = credentials.delete(&name) {
                    tracing::warn!(credential = %name, error = %cleanup,
                        "could not remove the token of a Jira connection that was not added");
                }
            }
            Err(_) => {}
        }
        result
    }

    /// The connection's token; `None` when it is missing from the credential store.
    ///
    /// # Errors
    /// [`StoreError::Backend`] when the credential store fails.
    pub fn jira_token(
        &self,
        credentials: &dyn CredentialStore,
        connection: &JiraConnection,
    ) -> Result<Option<Secret>, StoreError> {
        credentials
            .get(&connection.credential_name)
            .map_err(credential_error)
    }

    /// Replaces the connection's token. The new one must belong to the same account, and
    /// may be of the other kind.
    ///
    /// # Errors
    /// [`JiraConnectionError::OtherAccount`], [`JiraConnectionError::NotFound`], and
    /// [`JiraConnectionError::Store`] when the credential store or the database fails. The
    /// earlier token and its details are kept in every case.
    pub fn replace_jira_token(
        &mut self,
        credentials: &mut dyn CredentialStore,
        id: JiraConnectionId,
        token: &JiraToken<'_>,
    ) -> Result<(), JiraConnectionError> {
        // Once the token was overwritten: the connection, and the earlier token if it
        // could be read.
        let mut overwritten: Option<(JiraConnection, Option<Secret>)> = None;
        let result = jira_write(self, |tx| {
            let connection = required_in(tx, id)?;
            if connection.account_id != token.account_id {
                return Err(JiraConnectionError::OtherAccount);
            }
            tx.execute(
                "UPDATE jira_connections SET auth_kind = ?2, account_name = ?3,
                     cloud_id = coalesce(?4, cloud_id)
                 WHERE id = ?1",
                params![
                    id.0,
                    token.auth_kind.as_str(),
                    token.account_name,
                    token.cloud_id
                ],
            )
            .map_err(map_err)?;
            // A busy commit runs this again: keep the token read the first time.
            let before = overwritten.take();
            let again = before.is_some();
            let earlier = match before {
                Some((_, earlier)) => earlier,
                None => credentials.get(&connection.credential_name).ok().flatten(),
            };
            let put = credentials.put(
                &connection.credential_name,
                Some(&connection.email),
                token.secret,
            );
            if put.is_ok() || again {
                overwritten = Some((connection, earlier));
            }
            put.map_err(credential_error)?;
            Ok(())
        });
        match (&result, overwritten) {
            (Ok(()), _) => tracing::info!(connection = id.0, "replaced Jira token"),
            (Err(_), Some((connection, earlier))) => {
                let name = &connection.credential_name;
                let restored = match &earlier {
                    Some(secret) => credentials.put(name, Some(&connection.email), secret),
                    None => credentials.delete(name).map(drop),
                };
                if let Err(err) = restored {
                    tracing::warn!(credential = %name, error = %err,
                        "could not put the earlier Jira token back");
                }
            }
            (Err(_), None) => {}
        }
        result
    }

    /// Changes the ticket query.
    ///
    /// # Errors
    /// [`JiraConnectionError::NotFound`]; [`JiraConnectionError::Store`] for an empty or
    /// too long query and backend failures.
    pub fn set_jira_query(
        &mut self,
        id: JiraConnectionId,
        jql: &str,
    ) -> Result<(), JiraConnectionError> {
        jira_write(self, |tx| {
            required_in(tx, id)?;
            tx.execute(
                "UPDATE jira_connections SET jql = ?2 WHERE id = ?1",
                params![id.0, jql],
            )
            .map_err(map_err)?;
            Ok(())
        })
    }

    /// Removes the connection: its token first, then its row. Worklogs posted through it
    /// are kept.
    ///
    /// # Errors
    /// [`JiraConnectionError::NotFound`]; [`JiraConnectionError::Store`] when the token
    /// cannot be deleted (nothing is removed) or the database fails (the connection stays
    /// without a token, and removing it again completes the removal).
    pub fn remove_jira_connection(
        &mut self,
        credentials: &mut dyn CredentialStore,
        id: JiraConnectionId,
    ) -> Result<(), JiraConnectionError> {
        jira_write(self, |tx| {
            let connection = required_in(tx, id)?;
            credentials
                .delete(&connection.credential_name)
                .map_err(credential_error)?;
            tx.execute("DELETE FROM jira_connections WHERE id = ?1", [id.0])
                .map_err(map_err)?;
            Ok(())
        })?;
        tracing::info!(connection = id.0, "removed Jira connection and its token");
        Ok(())
    }

    /// Deletes this app's Jira tokens that the connection does not use, left by a crash
    /// while adding one. Returns how many. The write lock keeps it from seeing a token
    /// whose connection is just being added.
    ///
    /// # Errors
    /// [`StoreError::Backend`] when the credential store or the database fails.
    pub fn delete_leftover_jira_tokens(
        &mut self,
        credentials: &mut dyn CredentialStore,
    ) -> Result<usize, StoreError> {
        let is_jira = |name: &CredentialName| name.provider() == CredentialProvider::Jira;
        // Usually there is nothing to delete, and no need for the write lock.
        let in_use = connection_in(&self.conn)?.map(|c| c.credential_name);
        let listed = credentials.list().map_err(credential_error)?;
        if !listed
            .iter()
            .any(|name| is_jira(name) && Some(name) != in_use.as_ref())
        {
            return Ok(0);
        }
        let options = self.options;
        write(&mut self.conn, options, |tx| {
            let in_use = connection_in(tx)?.map(|c| c.credential_name);
            let mut deleted = 0;
            for name in credentials.list().map_err(credential_error)? {
                if is_jira(&name) && Some(&name) != in_use.as_ref() {
                    credentials.delete(&name).map_err(credential_error)?;
                    tracing::info!(credential = %name, "deleted a leftover Jira token");
                    deleted += 1;
                }
            }
            Ok(deleted)
        })
    }
}
