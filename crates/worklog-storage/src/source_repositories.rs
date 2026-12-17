//! Repositories a provider connection syncs, with their last sync status (migration 0006,
//! ADR-0015).
//!
//! This is sync configuration and bookkeeping, never evidence: choosing or dropping a
//! repository changes no evidence, and removing the connection (or forgetting the
//! repository) removes its rows by cascade.

use chrono::{DateTime, Utc};
use rusqlite::{OptionalExtension, params};
use worklog_core::StoreError;
use worklog_evidence::{EvidenceUid, Provider, RemoteRepositoryKey, SyncRunStatus};

use crate::connection::{map_err, write};
use crate::convert::{from_millis, parse_text, to_millis};
use crate::evidence::{EvidenceSourceId, ensure_remote, find_remote, invalid, key_from_row};
use crate::store::SqliteStore;

/// Outcome of the last sync of one repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceRepositoryStatus {
    /// `ok`, `partial` or `failed` (never `running`).
    pub status: SyncRunStatus,
    /// When it was last synced.
    pub last_sync_at: DateTime<Utc>,
    /// When it last synced completely; kept from earlier syncs when this one failed.
    pub last_ok_at: Option<DateTime<Utc>>,
    /// Short error code (`partial` and `failed` only).
    pub error_code: Option<String>,
    /// Actionable explanation written by the app, never a response body.
    pub error_detail: Option<String>,
    /// Pull requests the provider returned in the last sync.
    pub pull_requests_seen: u64,
    /// Evidence items recorded (new or seen again) in the last sync.
    pub items_recorded: u64,
}

/// A repository chosen for a connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceRepository {
    /// The repository.
    pub key: RemoteRepositoryKey,
    /// Excluded repositories are never synced.
    pub excluded: bool,
    /// The provider's repository id, once a sync has seen it.
    pub provider_id: Option<u64>,
    /// When it was chosen.
    pub added_at: DateTime<Utc>,
    /// The last sync, if any.
    pub status: Option<SourceRepositoryStatus>,
}

const MAX_DETAIL_CHARS: usize = 500;

fn source_instance(
    conn: &rusqlite::Connection,
    source: EvidenceSourceId,
) -> Result<(Provider, String), StoreError> {
    let row: Option<(String, String)> = conn
        .query_row(
            "SELECT provider, instance FROM evidence_sources WHERE id = ?1",
            [source.0],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(map_err)?;
    let (provider, instance) = row.ok_or(StoreError::NotFound {
        entity: "evidence source",
        id: source.0,
    })?;
    Ok((parse_text(&provider).map_err(map_err)?, instance))
}

impl SqliteStore {
    /// Chooses a repository for a GitHub or GitLab connection to sync. Returns `false`
    /// when it was already chosen.
    ///
    /// # Errors
    /// [`StoreError::NotFound`] for an unknown source; [`StoreError::InvalidData`] for a
    /// local Git source, a repository on another host than the connection, or an
    /// excluded repository.
    pub fn add_source_repository(
        &mut self,
        source: EvidenceSourceId,
        key: &RemoteRepositoryKey,
        at: DateTime<Utc>,
    ) -> Result<bool, StoreError> {
        let (provider, instance) = source_instance(&self.conn, source)?;
        if !matches!(provider, Provider::GitHub | Provider::GitLab) {
            return Err(invalid(
                "only GitHub and GitLab connections sync repositories",
            ));
        }
        if key.authority() != instance {
            return Err(invalid(format!(
                "this repository is not on {instance}, the connection's host"
            )));
        }
        write(&mut self.conn, self.options, |tx| {
            let (repository, excluded) = ensure_remote(tx, key, at)?;
            if excluded {
                return Err(invalid(
                    "this repository is excluded; include it again before syncing it",
                ));
            }
            let added = tx
                .execute(
                    "INSERT OR IGNORE INTO source_repositories
                         (source_id, remote_repository_id, added_at)
                     VALUES (?1, ?2, ?3)",
                    params![source.0, repository, to_millis(at)],
                )
                .map_err(map_err)?;
            Ok(added == 1)
        })
    }

    /// Stops syncing a repository for a connection. Evidence already collected stays.
    /// Returns `false` when it was not chosen.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure.
    pub fn remove_source_repository(
        &mut self,
        source: EvidenceSourceId,
        key: &RemoteRepositoryKey,
    ) -> Result<bool, StoreError> {
        write(&mut self.conn, self.options, |tx| {
            let Some((repository, _)) = find_remote(tx, key)? else {
                return Ok(false);
            };
            let removed = tx
                .execute(
                    "DELETE FROM source_repositories
                     WHERE source_id = ?1 AND remote_repository_id = ?2",
                    params![source.0, repository],
                )
                .map_err(map_err)?;
            Ok(removed == 1)
        })
    }

    /// The repositories a connection syncs, by key.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure or invalid stored data.
    pub fn source_repositories(
        &self,
        source: EvidenceSourceId,
    ) -> Result<Vec<SourceRepository>, StoreError> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT r.host, r.port, r.path, r.excluded, r.provider_repo_id, s.added_at,
                        s.status, s.last_sync_at, s.last_ok_at, s.error_code, s.error_detail,
                        s.pull_requests_seen, s.items_recorded
                 FROM source_repositories s
                 JOIN remote_repositories r ON r.id = s.remote_repository_id
                 WHERE s.source_id = ?1
                 ORDER BY r.host, r.port, r.path",
            )
            .map_err(map_err)?;
        let rows = stmt
            .query_map([source.0], |row| {
                let status = match row.get::<_, Option<String>>(6)? {
                    Some(status) => Some(SourceRepositoryStatus {
                        status: parse_text(&status)?,
                        last_sync_at: from_millis(row.get(7)?)?,
                        last_ok_at: row.get::<_, Option<i64>>(8)?.map(from_millis).transpose()?,
                        error_code: row.get(9)?,
                        error_detail: row.get(10)?,
                        pull_requests_seen: u64::try_from(row.get::<_, i64>(11)?).unwrap_or(0),
                        items_recorded: u64::try_from(row.get::<_, i64>(12)?).unwrap_or(0),
                    }),
                    None => None,
                };
                Ok(SourceRepository {
                    key: key_from_row(row, 0)?,
                    excluded: row.get(3)?,
                    provider_id: row
                        .get::<_, Option<i64>>(4)?
                        .and_then(|id| u64::try_from(id).ok()),
                    added_at: from_millis(row.get(5)?)?,
                    status,
                })
            })
            .map_err(map_err)?;
        rows.collect::<Result<_, _>>().map_err(map_err)
    }

    /// Records the outcome of syncing one chosen repository. `last_ok_at` is kept from
    /// the previous status when this one is not `ok`.
    ///
    /// # Errors
    /// [`StoreError::InvalidData`] for a `running` status, an `ok` status with an error
    /// code, a `partial` or `failed` status without one, a malformed error code or a
    /// repository that is not chosen for the source.
    pub fn record_source_repository_status(
        &mut self,
        source: EvidenceSourceId,
        key: &RemoteRepositoryKey,
        status: &SourceRepositoryStatus,
    ) -> Result<(), StoreError> {
        match (status.status, &status.error_code) {
            (SyncRunStatus::Running, _) => {
                return Err(invalid("a repository status is ok, partial or failed"));
            }
            (SyncRunStatus::Ok, Some(_)) => {
                return Err(invalid("an ok repository status has no error code"));
            }
            (SyncRunStatus::Partial | SyncRunStatus::Failed, None) => {
                return Err(invalid(
                    "a partial or failed repository status needs a code",
                ));
            }
            _ => {}
        }
        if let Some(code) = &status.error_code {
            let valid = code.len() <= 64
                && !code.is_empty()
                && code
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
            if !valid {
                return Err(invalid("error codes are short lowercase identifiers"));
            }
        }
        let detail = status
            .error_detail
            .as_deref()
            .map(|detail| detail.chars().take(MAX_DETAIL_CHARS).collect::<String>());
        let seen = i64::try_from(status.pull_requests_seen).unwrap_or(i64::MAX);
        let recorded = i64::try_from(status.items_recorded).unwrap_or(i64::MAX);
        let ok_at = (status.status == SyncRunStatus::Ok).then_some(status.last_sync_at);
        write(&mut self.conn, self.options, |tx| {
            let Some((repository, _)) = find_remote(tx, key)? else {
                return Err(invalid("the repository is not chosen for this connection"));
            };
            let changed = tx
                .execute(
                    "UPDATE source_repositories SET status = ?3, last_sync_at = ?4,
                         last_ok_at = coalesce(?5, last_ok_at), error_code = ?6,
                         error_detail = ?7, pull_requests_seen = ?8, items_recorded = ?9
                     WHERE source_id = ?1 AND remote_repository_id = ?2",
                    params![
                        source.0,
                        repository,
                        status.status.as_str(),
                        to_millis(status.last_sync_at),
                        ok_at.map(to_millis),
                        status.error_code,
                        detail,
                        seen,
                        recorded
                    ],
                )
                .map_err(map_err)?;
            if changed == 0 {
                return Err(invalid("the repository is not chosen for this connection"));
            }
            Ok(())
        })
    }

    /// Items a source currently observes that belong to a pull or merge request
    /// (reviews, review requests, approvals, comments), by uid.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure.
    pub fn observed_change_request_items(
        &self,
        source: EvidenceSourceId,
        change_request: &EvidenceUid,
    ) -> Result<Vec<EvidenceUid>, StoreError> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT i.uid FROM evidence_observations o
                 JOIN evidence_items i ON i.id = o.evidence_id
                 JOIN evidence_revisions r ON r.id = o.revision_id
                 WHERE o.source_id = ?1 AND r.change_request_uid = ?2
                 ORDER BY i.uid",
            )
            .map_err(map_err)?;
        let rows = stmt
            .query_map(params![source.0, change_request.as_str()], |row| {
                row.get::<_, String>(0)
            })
            .map_err(map_err)?;
        let uids: Vec<String> = rows.collect::<Result<_, _>>().map_err(map_err)?;
        // Uids are opaque and only built by the model; a stored one is read back through
        // its own serde form.
        uids.into_iter()
            .map(|uid| {
                serde_json::from_value::<EvidenceUid>(serde_json::Value::String(uid))
                    .map_err(|err| invalid(format!("stored uid: {err}")))
            })
            .collect()
    }

    /// Whether `source` currently observes the item.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure.
    pub fn is_observed_by(
        &self,
        source: EvidenceSourceId,
        uid: &EvidenceUid,
    ) -> Result<bool, StoreError> {
        self.conn
            .query_row(
                "SELECT count(*) > 0 FROM evidence_observations o
                 JOIN evidence_items i ON i.id = o.evidence_id
                 WHERE o.source_id = ?1 AND i.uid = ?2",
                params![source.0, uid.as_str()],
                |row| row.get(0),
            )
            .map_err(map_err)
    }
}
