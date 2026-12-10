//! Local Git collector configuration and repository status (migration 0004, ADR-0013).
//!
//! - **Configuration** (`git_scan_roots`, `git_manual_repositories`, `git_identities`,
//!   `evidence_settings`): what you set up.
//! - **Sync metadata** (`git_repositories`): what the last sync found per repository.
//!   Mutable and never part of evidence; commits and sightings go through
//!   [`SqliteStore::record_commit`].

use chrono::{DateTime, Utc};
use rusqlite::{OptionalExtension, Row, params};
use worklog_core::StoreError;
use worklog_evidence::{
    Email, EmailIdentity, IdentitySet, IdentitySource, LocalCloneId, RetentionSettings,
};

use crate::connection::{map_err, write};
use crate::convert::{from_millis, to_millis};
use crate::store::SqliteStore;

const RETENTION_KEY: &str = "retention";

fn invalid(message: impl Into<String>) -> StoreError {
    StoreError::InvalidData(message.into())
}

/// The comparison key of a Windows path: the [`LocalCloneId`] normalisation
/// (case-insensitive, `\` separators, no trailing separator).
fn path_key(path: &str) -> Result<String, StoreError> {
    LocalCloneId::from_worktree_path(path)
        .map(|id| id.as_str().to_owned())
        .map_err(|_| invalid("a path is required"))
}

/// A configured folder: a scan root or a repository added by hand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfiguredPath {
    /// The path as entered.
    pub path: String,
    /// When it was added.
    pub created_at: DateTime<Utc>,
}

/// One of your Git email addresses with every source it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredGitIdentity {
    /// The address (lowercase).
    pub email: Email,
    /// Where it came from, oldest first.
    pub sources: Vec<IdentitySource>,
    /// Switched-off addresses never match.
    pub enabled: bool,
}

impl StoredGitIdentity {
    /// Whether the address was added by you (by hand or as a GitHub no-reply address),
    /// as opposed to discovered in Git configuration.
    #[must_use]
    pub fn is_user_added(&self) -> bool {
        self.sources.iter().all(is_user_added)
    }
}

fn is_user_added(source: &IdentitySource) -> bool {
    matches!(
        source,
        IdentitySource::Manual | IdentitySource::GitHubNoReply
    )
}

/// Outcome of a repository's last sync.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitRepositoryState {
    /// Collected.
    Ok,
    /// Git refused or could not read it (for example "dubious ownership").
    Unreadable,
    /// Git failed while collecting (timeout, output limit, unexpected output).
    Failed,
    /// Excluded: not collected.
    Excluded,
    /// No longer found by the last scan. Its evidence is kept.
    Missing,
}

impl GitRepositoryState {
    fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Unreadable => "unreadable",
            Self::Failed => "failed",
            Self::Excluded => "excluded",
            Self::Missing => "missing",
        }
    }

    fn parse(text: &str) -> rusqlite::Result<Self> {
        Ok(match text {
            "ok" => Self::Ok,
            "unreadable" => Self::Unreadable,
            "failed" => Self::Failed,
            "excluded" => Self::Excluded,
            "missing" => Self::Missing,
            other => {
                return Err(rusqlite::Error::FromSqlConversionFailure(
                    3,
                    rusqlite::types::Type::Text,
                    format!("unknown repository status {other:?}").into(),
                ));
            }
        })
    }

    fn has_error(self) -> bool {
        matches!(self, Self::Unreadable | Self::Failed)
    }
}

/// What the main worktree's HEAD points at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeadState {
    /// On a branch (`refs/heads/…`).
    Branch {
        /// Full ref name.
        name: String,
        /// Commit, unless the branch has no commit yet.
        sha: Option<String>,
    },
    /// Detached at a commit.
    Detached {
        /// The commit.
        sha: String,
    },
    /// No commit yet.
    Unborn,
}

/// The collector's view of one repository after its last sync.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitRepositoryStatus {
    /// Repository path: the main worktree, or the folder that could not be read.
    pub path: String,
    /// The local clone, once readable.
    pub clone: Option<LocalCloneId>,
    /// Outcome.
    pub state: GitRepositoryState,
    /// Short error identifier for `Unreadable` and `Failed`.
    pub error_code: Option<String>,
    /// Actionable explanation for `Unreadable` and `Failed` (never Git's raw output).
    pub error_detail: Option<String>,
    /// HEAD of the main worktree, when readable.
    pub head: Option<HeadState>,
    /// Worktrees (main plus linked).
    pub worktree_count: u32,
    /// New commit revisions stored by the last sync.
    pub commits_added: u64,
    /// Last sync.
    pub last_sync_at: DateTime<Utc>,
    /// Last successful sync.
    pub last_ok_at: Option<DateTime<Utc>>,
}

fn status_from_row(row: &Row<'_>) -> rusqlite::Result<GitRepositoryStatus> {
    let clone_key: Option<String> = row.get(2)?;
    let head_state: Option<String> = row.get(6)?;
    let head_ref: Option<String> = row.get(7)?;
    let head_sha: Option<String> = row.get(8)?;
    let head = match (head_state.as_deref(), head_ref, head_sha) {
        (Some("branch"), Some(name), sha) => Some(HeadState::Branch { name, sha }),
        (Some("detached"), _, Some(sha)) => Some(HeadState::Detached { sha }),
        (Some("unborn"), _, _) => Some(HeadState::Unborn),
        _ => None,
    };
    Ok(GitRepositoryStatus {
        path: row.get(1)?,
        clone: clone_key
            .map(|key| LocalCloneId::from_worktree_path(&key))
            .transpose()
            .map_err(|err| {
                rusqlite::Error::FromSqlConversionFailure(
                    2,
                    rusqlite::types::Type::Text,
                    Box::new(err),
                )
            })?,
        state: GitRepositoryState::parse(&row.get::<_, String>(3)?)?,
        error_code: row.get(4)?,
        error_detail: row.get(5)?,
        head,
        worktree_count: row.get(9)?,
        commits_added: u64::try_from(row.get::<_, i64>(10)?).unwrap_or(0),
        last_sync_at: from_millis(row.get(11)?)?,
        last_ok_at: row
            .get::<_, Option<i64>>(12)?
            .map(from_millis)
            .transpose()?,
    })
}

fn identity_sources(text: &str) -> rusqlite::Result<Vec<IdentitySource>> {
    serde_json::from_str(text).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(1, rusqlite::types::Type::Text, Box::new(err))
    })
}

fn sources_json(sources: &[IdentitySource]) -> Result<String, StoreError> {
    serde_json::to_string(sources).map_err(|err| invalid(format!("identity sources: {err}")))
}

impl SqliteStore {
    // ----- scan roots and manual repositories ------------------------------------------

    fn configured_paths(&self, table: &str) -> Result<Vec<ConfiguredPath>, StoreError> {
        let mut stmt = self
            .conn
            .prepare(&format!(
                "SELECT path, created_at FROM {table} ORDER BY path_key"
            ))
            .map_err(map_err)?;
        let rows = stmt
            .query_map([], |row| {
                Ok(ConfiguredPath {
                    path: row.get(0)?,
                    created_at: from_millis(row.get(1)?)?,
                })
            })
            .map_err(map_err)?;
        rows.collect::<Result<_, _>>().map_err(map_err)
    }

    fn add_configured_path(
        &mut self,
        table: &str,
        path: &str,
        at: DateTime<Utc>,
    ) -> Result<bool, StoreError> {
        let key = path_key(path)?;
        let path = path.trim().to_owned();
        write(&mut self.conn, self.options, |tx| {
            let added = tx
                .execute(
                    &format!(
                        "INSERT INTO {table} (path_key, path, created_at) VALUES (?1, ?2, ?3)
                         ON CONFLICT (path_key) DO NOTHING"
                    ),
                    params![key, path, to_millis(at)],
                )
                .map_err(map_err)?;
            Ok(added == 1)
        })
    }

    fn remove_configured_path(&mut self, table: &str, path: &str) -> Result<bool, StoreError> {
        let key = path_key(path)?;
        write(&mut self.conn, self.options, |tx| {
            let removed = tx
                .execute(&format!("DELETE FROM {table} WHERE path_key = ?1"), [&key])
                .map_err(map_err)?;
            Ok(removed == 1)
        })
    }

    /// Folders scanned for repositories.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure.
    pub fn git_scan_roots(&self) -> Result<Vec<ConfiguredPath>, StoreError> {
        self.configured_paths("git_scan_roots")
    }

    /// Adds a scan root; `false` when it was already configured.
    ///
    /// # Errors
    /// [`StoreError::InvalidData`] for a blank path; backend failures.
    pub fn add_git_scan_root(&mut self, path: &str, at: DateTime<Utc>) -> Result<bool, StoreError> {
        self.add_configured_path("git_scan_roots", path, at)
    }

    /// Removes a scan root; `false` when it was not configured. Evidence is kept.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure.
    pub fn remove_git_scan_root(&mut self, path: &str) -> Result<bool, StoreError> {
        self.remove_configured_path("git_scan_roots", path)
    }

    /// Repositories added by hand.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure.
    pub fn manual_git_repositories(&self) -> Result<Vec<ConfiguredPath>, StoreError> {
        self.configured_paths("git_manual_repositories")
    }

    /// Registers a repository by hand; `false` when it was already registered.
    ///
    /// # Errors
    /// [`StoreError::InvalidData`] for a blank path; backend failures.
    pub fn add_manual_git_repository(
        &mut self,
        path: &str,
        at: DateTime<Utc>,
    ) -> Result<bool, StoreError> {
        self.add_configured_path("git_manual_repositories", path, at)
    }

    /// Unregisters a repository added by hand; `false` when it was not registered.
    /// Evidence is kept (exclude or forget the clone to remove it).
    ///
    /// # Errors
    /// [`StoreError`] on backend failure.
    pub fn remove_manual_git_repository(&mut self, path: &str) -> Result<bool, StoreError> {
        self.remove_configured_path("git_manual_repositories", path)
    }

    // ----- identities -----------------------------------------------------------------

    /// Every configured Git email address.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure or invalid stored data.
    pub fn git_identities(&self) -> Result<Vec<StoredGitIdentity>, StoreError> {
        let mut stmt = self
            .conn
            .prepare("SELECT email, sources, enabled FROM git_identities ORDER BY email")
            .map_err(map_err)?;
        let rows = stmt
            .query_map([], |row| {
                Ok(StoredGitIdentity {
                    email: Email::parse(&row.get::<_, String>(0)?).map_err(|err| {
                        rusqlite::Error::FromSqlConversionFailure(
                            0,
                            rusqlite::types::Type::Text,
                            Box::new(err),
                        )
                    })?,
                    sources: identity_sources(&row.get::<_, String>(1)?)?,
                    enabled: row.get(2)?,
                })
            })
            .map_err(map_err)?;
        rows.collect::<Result<_, _>>().map_err(map_err)
    }

    /// The identity set commits are attributed with: one entry per address and source.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure or invalid stored data.
    pub fn git_identity_set(&self) -> Result<IdentitySet, StoreError> {
        let identities = self
            .git_identities()?
            .into_iter()
            .flat_map(|stored| {
                let StoredGitIdentity {
                    email,
                    sources,
                    enabled,
                } = stored;
                sources.into_iter().map(move |source| EmailIdentity {
                    email: email.clone(),
                    source,
                    enabled,
                })
            })
            .collect();
        Ok(IdentitySet::new(identities))
    }

    /// Adds identities and returns the number of new addresses.
    ///
    /// - A new address from global Git configuration, or one you add (by hand, GitHub
    ///   no-reply), is switched **on**.
    /// - A new address found only in one repository's configuration is switched **off**:
    ///   a repository's `.git/config` travels with copied folders and test projects, so
    ///   it may name someone else or a placeholder. You switch it on in the UI.
    /// - A known address gains the new source and keeps its setting, except that adding
    ///   it yourself switches it on.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure or invalid stored data.
    pub fn add_git_identities(
        &mut self,
        identities: &[(Email, IdentitySource)],
        at: DateTime<Utc>,
    ) -> Result<usize, StoreError> {
        write(&mut self.conn, self.options, |tx| {
            let mut added = 0;
            for (email, source) in identities {
                let existing: Option<String> = tx
                    .query_row(
                        "SELECT sources FROM git_identities WHERE email = ?1",
                        [email.as_str()],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(map_err)?;
                match existing {
                    None => {
                        let enabled = !matches!(source, IdentitySource::RepositoryGitConfig { .. });
                        tx.execute(
                            "INSERT INTO git_identities (email, sources, enabled, created_at,
                                 updated_at) VALUES (?1, ?2, ?3, ?4, ?4)",
                            params![
                                email.as_str(),
                                sources_json(std::slice::from_ref(source))?,
                                enabled,
                                to_millis(at)
                            ],
                        )
                        .map_err(map_err)?;
                        added += 1;
                    }
                    Some(text) => {
                        let mut sources = identity_sources(&text).map_err(map_err)?;
                        if !sources.contains(source) {
                            sources.push(source.clone());
                            tx.execute(
                                "UPDATE git_identities SET sources = ?2, updated_at = ?3
                                 WHERE email = ?1",
                                params![email.as_str(), sources_json(&sources)?, to_millis(at)],
                            )
                            .map_err(map_err)?;
                        }
                        if is_user_added(source) {
                            tx.execute(
                                "UPDATE git_identities SET enabled = 1, updated_at = ?2
                                 WHERE email = ?1 AND enabled = 0",
                                params![email.as_str(), to_millis(at)],
                            )
                            .map_err(map_err)?;
                        }
                    }
                }
            }
            Ok(added)
        })
    }

    /// Switches an address on or off. Switching off stops future collection only;
    /// commits already stored are kept.
    ///
    /// # Errors
    /// [`StoreError::NotFound`] for an unknown address; backend failures.
    pub fn set_git_identity_enabled(
        &mut self,
        email: &Email,
        enabled: bool,
        at: DateTime<Utc>,
    ) -> Result<(), StoreError> {
        write(&mut self.conn, self.options, |tx| {
            let changed = tx
                .execute(
                    "UPDATE git_identities SET enabled = ?2, updated_at = ?3 WHERE email = ?1",
                    params![email.as_str(), enabled, to_millis(at)],
                )
                .map_err(map_err)?;
            if changed == 0 {
                return Err(StoreError::NotFound {
                    entity: "git identity",
                    id: 0,
                });
            }
            Ok(())
        })
    }

    /// Removes the sources you added (by hand, GitHub no-reply) from an address. An
    /// address that was also discovered in Git configuration stays (switch it off
    /// instead); otherwise it is deleted. Returns whether the address is gone.
    ///
    /// # Errors
    /// [`StoreError::NotFound`] for an unknown address; backend failures.
    pub fn remove_git_identity(
        &mut self,
        email: &Email,
        at: DateTime<Utc>,
    ) -> Result<bool, StoreError> {
        write(&mut self.conn, self.options, |tx| {
            let text: String = tx
                .query_row(
                    "SELECT sources FROM git_identities WHERE email = ?1",
                    [email.as_str()],
                    |row| row.get(0),
                )
                .optional()
                .map_err(map_err)?
                .ok_or(StoreError::NotFound {
                    entity: "git identity",
                    id: 0,
                })?;
            let remaining: Vec<IdentitySource> = identity_sources(&text)
                .map_err(map_err)?
                .into_iter()
                .filter(|source| !is_user_added(source))
                .collect();
            if remaining.is_empty() {
                tx.execute(
                    "DELETE FROM git_identities WHERE email = ?1",
                    [email.as_str()],
                )
                .map_err(map_err)?;
                return Ok(true);
            }
            tx.execute(
                "UPDATE git_identities SET sources = ?2, updated_at = ?3 WHERE email = ?1",
                params![email.as_str(), sources_json(&remaining)?, to_millis(at)],
            )
            .map_err(map_err)?;
            Ok(false)
        })
    }

    // ----- retention ------------------------------------------------------------------

    /// Evidence content retention (bodies off by default, ADR-0008).
    ///
    /// # Errors
    /// [`StoreError`] on backend failure or invalid stored data.
    pub fn retention_settings(&self) -> Result<RetentionSettings, StoreError> {
        let text: Option<String> = self
            .conn
            .query_row(
                "SELECT value FROM evidence_settings WHERE key = ?1",
                [RETENTION_KEY],
                |row| row.get(0),
            )
            .optional()
            .map_err(map_err)?;
        match text {
            None => Ok(RetentionSettings::default()),
            Some(text) => serde_json::from_str(&text)
                .map_err(|err| invalid(format!("stored retention settings: {err}"))),
        }
    }

    /// Stores the retention settings. They apply to evidence collected from now on.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure.
    pub fn set_retention_settings(
        &mut self,
        settings: RetentionSettings,
    ) -> Result<(), StoreError> {
        let text = serde_json::to_string(&settings)
            .map_err(|err| invalid(format!("retention settings: {err}")))?;
        write(&mut self.conn, self.options, |tx| {
            tx.execute(
                "INSERT INTO evidence_settings (key, value) VALUES (?1, ?2)
                 ON CONFLICT (key) DO UPDATE SET value = excluded.value",
                params![RETENTION_KEY, text],
            )
            .map_err(map_err)?;
            Ok(())
        })
    }

    // ----- repository status ----------------------------------------------------------

    /// Every repository the collector has found, by path.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure or invalid stored data.
    pub fn git_repositories(&self) -> Result<Vec<GitRepositoryStatus>, StoreError> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT g.path_key, g.path, c.worktree_key, g.status, g.error_code,
                        g.error_detail, g.head_state, g.head_ref, g.head_sha,
                        g.worktree_count, g.commits_added, g.last_sync_at, g.last_ok_at
                 FROM git_repositories g LEFT JOIN local_clones c ON c.id = g.clone_id
                 ORDER BY g.path_key",
            )
            .map_err(map_err)?;
        let rows = stmt.query_map([], status_from_row).map_err(map_err)?;
        rows.collect::<Result<_, _>>().map_err(map_err)
    }

    /// Records the outcome of a repository's sync. `last_ok_at` is kept from the previous
    /// record unless this one is `Ok`.
    ///
    /// # Errors
    /// [`StoreError::InvalidData`] when an error state lacks an error code or another
    /// state has one; backend failures.
    pub fn record_git_repository_status(
        &mut self,
        status: &GitRepositoryStatus,
    ) -> Result<(), StoreError> {
        if status.state.has_error() != status.error_code.is_some() {
            return Err(invalid(
                "unreadable and failed repositories, and only those, carry an error code",
            ));
        }
        let key = path_key(&status.path)?;
        let (head_state, head_ref, head_sha) = match &status.head {
            None => (None, None, None),
            Some(HeadState::Branch { name, sha }) => {
                (Some("branch"), Some(name.as_str()), sha.as_deref())
            }
            Some(HeadState::Detached { sha }) => (Some("detached"), None, Some(sha.as_str())),
            Some(HeadState::Unborn) => (Some("unborn"), None, None),
        };
        let commits_added = i64::try_from(status.commits_added).unwrap_or(i64::MAX);
        let ok_at =
            (status.state == GitRepositoryState::Ok).then(|| to_millis(status.last_sync_at));
        write(&mut self.conn, self.options, |tx| {
            let clone_id: Option<i64> = match &status.clone {
                None => None,
                Some(id) => tx
                    .query_row(
                        "SELECT id FROM local_clones WHERE worktree_key = ?1",
                        [id.as_str()],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(map_err)?,
            };
            tx.execute(
                "INSERT INTO git_repositories (path_key, path, clone_id, status, error_code,
                     error_detail, head_state, head_ref, head_sha, worktree_count,
                     commits_added, last_sync_at, last_ok_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
                 ON CONFLICT (path_key) DO UPDATE SET
                     path = excluded.path, clone_id = ifnull(excluded.clone_id, clone_id),
                     status = excluded.status, error_code = excluded.error_code,
                     error_detail = excluded.error_detail,
                     head_state = ifnull(excluded.head_state, head_state),
                     head_ref = CASE WHEN excluded.head_state IS NULL THEN head_ref
                                     ELSE excluded.head_ref END,
                     head_sha = CASE WHEN excluded.head_state IS NULL THEN head_sha
                                     ELSE excluded.head_sha END,
                     worktree_count = excluded.worktree_count,
                     commits_added = excluded.commits_added,
                     last_sync_at = excluded.last_sync_at,
                     last_ok_at = ifnull(excluded.last_ok_at, last_ok_at)",
                params![
                    key,
                    status.path.trim(),
                    clone_id,
                    status.state.as_str(),
                    status.error_code,
                    status.error_detail,
                    head_state,
                    head_ref,
                    head_sha,
                    status.worktree_count,
                    commits_added,
                    to_millis(status.last_sync_at),
                    ok_at
                ],
            )
            .map_err(map_err)?;
            Ok(())
        })
    }

    /// Marks every repository not in `found` (path keys of this scan) as missing, at
    /// `at`. Their evidence is kept. Returns how many changed.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure.
    pub fn mark_missing_git_repositories(
        &mut self,
        found: &[String],
        at: DateTime<Utc>,
    ) -> Result<usize, StoreError> {
        let found: Vec<String> = found
            .iter()
            .map(|path| path_key(path))
            .collect::<Result<_, _>>()?;
        write(&mut self.conn, self.options, |tx| {
            let mut stmt = tx
                .prepare("SELECT path_key FROM git_repositories WHERE status <> 'missing'")
                .map_err(map_err)?;
            let known: Vec<String> = stmt
                .query_map([], |row| row.get(0))
                .map_err(map_err)?
                .collect::<Result<_, _>>()
                .map_err(map_err)?;
            let mut changed = 0;
            for key in known.iter().filter(|key| !found.contains(key)) {
                changed += tx
                    .execute(
                        "UPDATE git_repositories SET status = 'missing', error_code = NULL,
                             error_detail = NULL, commits_added = 0, last_sync_at = ?2
                         WHERE path_key = ?1",
                        params![key, to_millis(at)],
                    )
                    .map_err(map_err)?;
            }
            Ok(changed)
        })
    }

    /// Drops a repository's status row (after forgetting its clone, or for a missing or
    /// unreadable folder you no longer want listed). Evidence is not touched.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure.
    pub fn remove_git_repository_status(&mut self, path: &str) -> Result<bool, StoreError> {
        let key = path_key(path)?;
        write(&mut self.conn, self.options, |tx| {
            let removed = tx
                .execute("DELETE FROM git_repositories WHERE path_key = ?1", [&key])
                .map_err(map_err)?;
            Ok(removed == 1)
        })
    }
}
