//! Connection lifecycle with credentials (ADR-0012).
//!
//! The database keeps only a connection's [`CredentialName`]; the token lives in a
//! [`CredentialStore`] (the Windows Credential Manager in the app). These operations keep
//! the two in step:
//!
//! - **Add:** the name must be unused; the token is written first, then the row. If the
//!   row cannot be inserted, the token is deleted again.
//! - **Remove:** the token is deleted first, then the row and its observations. If the
//!   token cannot be deleted, nothing is removed, so a secret is never left behind
//!   without the connection that explains it.
//! - Interrupted halfway (a crash between the two steps), the leftover is at worst a
//!   credential without a row, which [`SqliteStore::orphaned_credentials`] finds.

use chrono::{DateTime, Utc};
use rusqlite::OptionalExtension;
use worklog_core::StoreError;
use worklog_credentials::{
    CredentialError, CredentialName, CredentialProvider, CredentialStore, Secret,
};

use crate::connection::map_err;
use crate::evidence::{EvidenceSourceId, NewEvidenceSource, PurgeSummary};
use crate::store::SqliteStore;

fn credential_error(err: CredentialError) -> StoreError {
    StoreError::Backend(Box::new(err))
}

impl SqliteStore {
    /// The credential name for a new connection to `instance` (`github.com`, or a GitLab
    /// instance key such as `scm.example.com:8443`): `WorklogAssistant/<provider>/<instance>`,
    /// or with `-2`, `-3`, … when another connection already uses it.
    ///
    /// # Errors
    /// [`StoreError::InvalidData`] when `instance` cannot form a name; backend failures.
    pub fn available_credential_name(
        &self,
        provider: CredentialProvider,
        instance: &str,
    ) -> Result<CredentialName, StoreError> {
        for attempt in 1..=1000u32 {
            let id = if attempt == 1 {
                instance.to_owned()
            } else {
                format!("{instance}-{attempt}")
            };
            let name = CredentialName::new(provider, &id)
                .map_err(|err| StoreError::InvalidData(err.to_string()))?;
            if !self.credential_name_in_use(&name)? {
                return Ok(name);
            }
        }
        Err(StoreError::InvalidData(
            "too many connections to one instance".to_owned(),
        ))
    }

    fn credential_name_in_use(&self, name: &CredentialName) -> Result<bool, StoreError> {
        self.conn
            .query_row(
                "SELECT count(*) > 0 FROM evidence_sources WHERE credential_name = ?1",
                [name.as_str()],
                |row| row.get(0),
            )
            .map_err(map_err)
    }

    fn source_credential(
        &self,
        source: EvidenceSourceId,
    ) -> Result<(Option<CredentialName>, Option<String>), StoreError> {
        let row: Option<(Option<String>, Option<String>)> = self
            .conn
            .query_row(
                "SELECT credential_name, account_login FROM evidence_sources WHERE id = ?1",
                [source.0],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(map_err)?;
        let (name, login) = row.ok_or(StoreError::NotFound {
            entity: "evidence source",
            id: source.0,
        })?;
        let name = name
            .map(|name| CredentialName::parse(&name))
            .transpose()
            .map_err(|err| StoreError::InvalidData(err.to_string()))?;
        Ok((name, login))
    }

    /// Adds a GitHub or GitLab connection with its token. The token goes to
    /// `credentials`; the database stores only its name.
    ///
    /// # Errors
    /// [`StoreError::InvalidData`] for a source without a credential name or whose name
    /// is already used by another connection (the existing credential is not touched);
    /// [`StoreError::Backend`] when the credential store or the database fails, in which
    /// case nothing is left behind.
    pub fn add_connection(
        &mut self,
        credentials: &mut dyn CredentialStore,
        source: &NewEvidenceSource,
        secret: &Secret,
        at: DateTime<Utc>,
    ) -> Result<EvidenceSourceId, StoreError> {
        let name = source.credential_name().ok_or_else(|| {
            StoreError::InvalidData("this connection takes no credential".to_owned())
        })?;
        if self.credential_name_in_use(name)? {
            return Err(StoreError::InvalidData(
                "the credential name is used by another connection".to_owned(),
            ));
        }
        let login = source.account().map(|account| account.login.as_str());
        credentials
            .put(name, login, secret)
            .map_err(credential_error)?;
        match self.add_evidence_source(source, at) {
            Ok(id) => {
                tracing::info!(source = id.0, credential = %name, "added connection");
                Ok(id)
            }
            Err(err) => {
                if let Err(cleanup) = credentials.delete(name) {
                    tracing::warn!(credential = %name, error = %cleanup,
                        "could not remove the credential of a connection that was not added");
                }
                Err(err)
            }
        }
    }

    /// A connection's token; `None` for a connection without one (local Git) or when the
    /// credential is missing from the store.
    ///
    /// # Errors
    /// [`StoreError::NotFound`] for an unknown source; [`StoreError::Backend`] when the
    /// credential store fails.
    pub fn connection_secret(
        &self,
        credentials: &dyn CredentialStore,
        source: EvidenceSourceId,
    ) -> Result<Option<Secret>, StoreError> {
        match self.source_credential(source)?.0 {
            Some(name) => credentials.get(&name).map_err(credential_error),
            None => Ok(None),
        }
    }

    /// Replaces a connection's token (for example after the user rotates it).
    ///
    /// # Errors
    /// [`StoreError::NotFound`] for an unknown source; [`StoreError::InvalidData`] for a
    /// connection without a credential; [`StoreError::Backend`] when the store fails.
    pub fn replace_connection_secret(
        &self,
        credentials: &mut dyn CredentialStore,
        source: EvidenceSourceId,
        secret: &Secret,
    ) -> Result<(), StoreError> {
        let (name, login) = self.source_credential(source)?;
        let name = name.ok_or_else(|| {
            StoreError::InvalidData("this connection takes no credential".to_owned())
        })?;
        credentials
            .put(&name, login.as_deref(), secret)
            .map_err(credential_error)
    }

    /// Removes a connection: deletes its credential first, then the source and its
    /// observations (ADR-0011). If the credential cannot be deleted, nothing is removed.
    ///
    /// # Errors
    /// [`StoreError::NotFound`] for an unknown source; [`StoreError::Backend`] when the
    /// credential store or the database fails.
    pub fn remove_evidence_source(
        &mut self,
        source: EvidenceSourceId,
        credentials: &mut dyn CredentialStore,
    ) -> Result<PurgeSummary, StoreError> {
        if let (Some(name), _) = self.source_credential(source)? {
            credentials.delete(&name).map_err(credential_error)?;
            tracing::info!(source = source.0, credential = %name, "deleted connection credential");
        }
        self.purge_source(source)
    }

    /// This app's GitHub and GitLab credentials that no connection refers to (left by an
    /// interrupted add or remove). Callers may delete them. Jira credentials are left out:
    /// they never belong to an evidence source, so this cannot tell whether one is in use.
    ///
    /// # Errors
    /// [`StoreError::Backend`] when the credential store or the database fails.
    pub fn orphaned_credentials(
        &self,
        credentials: &dyn CredentialStore,
    ) -> Result<Vec<CredentialName>, StoreError> {
        let mut orphans = Vec::new();
        for name in credentials.list().map_err(credential_error)? {
            let evidence_source = match name.provider() {
                CredentialProvider::GitHub | CredentialProvider::GitLab => true,
                CredentialProvider::Jira => false,
            };
            if evidence_source && !self.credential_name_in_use(&name)? {
                orphans.push(name);
            }
        }
        Ok(orphans)
    }
}
