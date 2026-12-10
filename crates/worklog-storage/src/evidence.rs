//! Evidence storage (migrations 0002 and 0003; ADR-0008, ADR-0010, ADR-0011).
//!
//! - **Source evidence** (`evidence_items`, `evidence_revisions`) is insert-only; triggers
//!   reject `UPDATE`. Only purges (exclusion, forgetting, removing a source) delete.
//! - **Operational sync metadata** (`evidence_state`, `evidence_observations`,
//!   `revision_observations`, `sync_runs`, `sync_cursors`,
//!   `clone_sightings`) is mutable and never part of a revision.
//! - **Interpretations** (project links and overrides) never touch source evidence.

use std::collections::BTreeSet;

use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, Row, Transaction, params};
use worklog_core::StoreError;
use worklog_credentials::{CredentialName, CredentialProvider};
use worklog_evidence::{
    CloneSighting, CommitSha, ContentHash, EvidenceKind, EvidenceRevision, EvidenceSyncState,
    EvidenceUid, GitLabInstance, HostedProvider, HostedRepository, LocalClone, LocalCloneId,
    ProjectId, ProjectMap, ProjectResolution, Provider, ProviderAccount, RemoteRepository,
    RemoteRepositoryKey, RepositoryRef, RevisionOutcome, SyncRunId, SyncRunStatus, UpstreamStatus,
};

use crate::connection::{map_err, write};
use crate::convert::{from_millis, parse_text, to_millis};
use crate::store::SqliteStore;

macro_rules! row_id {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(pub i64);
    };
}

row_id!(
    /// Row id of an `evidence_sources` row.
    EvidenceSourceId
);
row_id!(
    /// Row id of a `remote_repositories` row.
    RemoteRepositoryId
);
row_id!(
    /// Row id of a `local_clones` row.
    LocalCloneRowId
);

pub(crate) fn invalid(message: impl Into<String>) -> StoreError {
    StoreError::InvalidData(message.into())
}

fn to_u64(value: i64, what: &str) -> rusqlite::Result<u64> {
    u64::try_from(value).map_err(|_| {
        rusqlite::Error::FromSqlConversionFailure(
            0,
            rusqlite::types::Type::Integer,
            Box::new(invalid(format!("{what} {value} out of range"))),
        )
    })
}

fn to_i64(value: u64, what: &str) -> Result<i64, StoreError> {
    i64::try_from(value).map_err(|_| invalid(format!("{what} {value} out of range")))
}

// ---------------------------------------------------------------------------- sources

/// A connection to configure: local Git, GitHub, or one GitLab instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewEvidenceSource {
    provider: Provider,
    instance: String,
    base_url: Option<String>,
    account: Option<ProviderAccount>,
    credential_name: Option<CredentialName>,
}

impl NewEvidenceSource {
    /// Local Git repositories on this machine. No account, no credential.
    #[must_use]
    pub fn local_git() -> Self {
        Self {
            provider: Provider::LocalGit,
            instance: "local".to_owned(),
            base_url: None,
            account: None,
            credential_name: None,
        }
    }

    /// github.com. `credential_name` names its token in the Credential Manager
    /// (ADR-0012); the token itself is never stored here.
    #[must_use]
    pub fn github(account: ProviderAccount, credential_name: CredentialName) -> Self {
        Self {
            provider: Provider::GitHub,
            instance: "github.com".to_owned(),
            base_url: None,
            account: Some(account),
            credential_name: Some(credential_name),
        }
    }

    /// A GitLab Self-Managed instance; `credential_name` as for [`Self::github`].
    #[must_use]
    pub fn gitlab(
        instance: &GitLabInstance,
        account: ProviderAccount,
        credential_name: CredentialName,
    ) -> Self {
        Self {
            provider: Provider::GitLab,
            instance: instance.key().to_owned(),
            base_url: Some(instance.base_url().to_owned()),
            account: Some(account),
            credential_name: Some(credential_name),
        }
    }

    /// The provider.
    #[must_use]
    pub fn provider(&self) -> Provider {
        self.provider
    }

    /// The name of the connection's credential.
    #[must_use]
    pub fn credential_name(&self) -> Option<&CredentialName> {
        self.credential_name.as_ref()
    }

    /// Your account on the provider.
    #[must_use]
    pub fn account(&self) -> Option<&ProviderAccount> {
        self.account.as_ref()
    }
}

/// The credential provider a source's credential must belong to.
pub(crate) fn credential_provider(provider: Provider) -> Option<CredentialProvider> {
    match provider {
        Provider::GitHub => Some(CredentialProvider::GitHub),
        Provider::GitLab => Some(CredentialProvider::GitLab),
        _ => None,
    }
}

/// A stored connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidenceSource {
    /// Row id.
    pub id: EvidenceSourceId,
    /// Provider.
    pub provider: Provider,
    /// `local`, `github.com`, or the GitLab instance key.
    pub instance: String,
    /// GitLab base URL.
    pub base_url: Option<String>,
    /// Your account on the provider.
    pub account: Option<ProviderAccount>,
    /// Name of its credential in the Credential Manager (never the secret).
    pub credential_name: Option<CredentialName>,
    /// Switched on.
    pub enabled: bool,
    /// Created.
    pub created_at: DateTime<Utc>,
}

fn source_from_row(row: &Row<'_>) -> rusqlite::Result<EvidenceSource> {
    let user_id: Option<i64> = row.get(4)?;
    let login: Option<String> = row.get(5)?;
    let account = match (user_id, login) {
        (Some(id), Some(login)) => Some(ProviderAccount {
            user_id: to_u64(id, "user id")?,
            login,
        }),
        _ => None,
    };
    Ok(EvidenceSource {
        id: EvidenceSourceId(row.get(0)?),
        provider: parse_text(&row.get::<_, String>(1)?)?,
        instance: row.get(2)?,
        base_url: row.get(3)?,
        account,
        credential_name: row
            .get::<_, Option<String>>(6)?
            .map(|name| CredentialName::parse(&name))
            .transpose()
            .map_err(|err| {
                rusqlite::Error::FromSqlConversionFailure(
                    6,
                    rusqlite::types::Type::Text,
                    Box::new(err),
                )
            })?,
        enabled: row.get(7)?,
        created_at: from_millis(row.get(8)?)?,
    })
}

const SOURCE_SELECT: &str = "SELECT id, provider, instance, base_url, account_user_id, \
     account_login, credential_name, enabled, created_at FROM evidence_sources";

// ------------------------------------------------------------------------ repositories

/// A stored remote repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredRemoteRepository {
    /// Row id.
    pub id: RemoteRepositoryId,
    /// Identity and provider facts.
    pub repository: RemoteRepository,
    /// Excluded: never collected, its evidence removed.
    pub excluded: bool,
}

/// A stored local clone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredLocalClone {
    /// Row id.
    pub id: LocalCloneRowId,
    /// The clone and its remotes.
    pub clone: LocalClone,
    /// Excluded: never collected, its commits removed.
    pub excluded: bool,
}

/// What a purge removed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PurgeSummary {
    /// Evidence items deleted (with all their revisions and state).
    pub items_deleted: usize,
    /// Local clones excluded or forgotten along the way.
    pub clones_affected: usize,
}

fn key_where() -> &'static str {
    "host = ?1 AND ifnull(port, 0) = ifnull(?2, 0) AND path = ?3"
}

fn find_remote(
    conn: &Connection,
    key: &RemoteRepositoryKey,
) -> Result<Option<(i64, bool)>, StoreError> {
    conn.query_row(
        &format!(
            "SELECT id, excluded FROM remote_repositories WHERE {}",
            key_where()
        ),
        params![key.host(), key.port(), key.path()],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .optional()
    .map_err(map_err)
}

/// Returns the row id and excluded flag of a remote repository, inserting it if new.
fn ensure_remote(
    tx: &Transaction<'_>,
    key: &RemoteRepositoryKey,
    at: DateTime<Utc>,
) -> Result<(i64, bool), StoreError> {
    if let Some(found) = find_remote(tx, key)? {
        return Ok(found);
    }
    tx.execute(
        "INSERT INTO remote_repositories (host, port, path, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?4)",
        params![key.host(), key.port(), key.path(), to_millis(at)],
    )
    .map_err(map_err)?;
    Ok((tx.last_insert_rowid(), false))
}

fn key_from_row(row: &Row<'_>, start: usize) -> rusqlite::Result<RemoteRepositoryKey> {
    let host: String = row.get(start)?;
    let port: Option<u16> = row.get(start + 1)?;
    let path: String = row.get(start + 2)?;
    RemoteRepositoryKey::from_parts(&host, port, &path).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(
            start,
            rusqlite::types::Type::Text,
            Box::new(invalid(err.to_string())),
        )
    })
}

pub(crate) fn clone_row(
    conn: &Connection,
    id: &LocalCloneId,
) -> Result<Option<(i64, bool)>, StoreError> {
    conn.query_row(
        "SELECT id, excluded FROM local_clones WHERE worktree_key = ?1",
        [id.as_str()],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .optional()
    .map_err(map_err)
}

/// Starts a fresh set of affected items (`temp.affected_items`) for a purge.
fn reset_affected(tx: &Transaction<'_>) -> Result<(), StoreError> {
    tx.execute(
        "CREATE TEMP TABLE IF NOT EXISTS affected_items (evidence_id INTEGER PRIMARY KEY)",
        [],
    )
    .map_err(map_err)?;
    tx.execute("DELETE FROM temp.affected_items", [])
        .map_err(map_err)?;
    Ok(())
}

/// For the affected items (ADR-0011): deletes items no source observes any more, points
/// each remaining item's state at its most recent observation, and deletes revisions no
/// source observed. Returns the number of items deleted.
fn collect_unobserved(tx: &Transaction<'_>) -> Result<usize, StoreError> {
    let deleted = tx
        .execute(
            "DELETE FROM evidence_items
             WHERE id IN (SELECT evidence_id FROM temp.affected_items)
               AND NOT EXISTS (SELECT 1 FROM evidence_observations o
                               WHERE o.evidence_id = evidence_items.id)",
            [],
        )
        .map_err(map_err)?;
    tx.execute(
        "UPDATE evidence_state SET
             current_revision_id = (SELECT o.revision_id FROM evidence_observations o
                 WHERE o.evidence_id = evidence_state.evidence_id
                 ORDER BY o.last_seen_at DESC, o.revision_id DESC LIMIT 1),
             last_seen_at = (SELECT max(o.last_seen_at) FROM evidence_observations o
                 WHERE o.evidence_id = evidence_state.evidence_id),
             last_seen_run_id = (SELECT o.last_seen_run_id FROM evidence_observations o
                 WHERE o.evidence_id = evidence_state.evidence_id
                 ORDER BY o.last_seen_at DESC, o.revision_id DESC LIMIT 1)
         WHERE evidence_id IN (SELECT evidence_id FROM temp.affected_items)",
        [],
    )
    .map_err(map_err)?;
    tx.execute(
        "DELETE FROM evidence_revisions
         WHERE evidence_id IN (SELECT evidence_id FROM temp.affected_items)
           AND NOT EXISTS (SELECT 1 FROM revision_observations ro
                           WHERE ro.revision_id = evidence_revisions.id)",
        [],
    )
    .map_err(map_err)?;
    tx.execute("DELETE FROM temp.affected_items", [])
        .map_err(map_err)?;
    Ok(deleted)
}

/// Deletes the sightings of one clone. Commits no longer seen in any clone lose their
/// local Git observation; those no other source observes are deleted.
fn purge_clone_evidence(tx: &Transaction<'_>, clone_id: i64) -> Result<usize, StoreError> {
    reset_affected(tx)?;
    tx.execute(
        "INSERT OR IGNORE INTO temp.affected_items
         SELECT evidence_id FROM clone_sightings WHERE clone_id = ?1",
        [clone_id],
    )
    .map_err(map_err)?;
    tx.execute(
        "DELETE FROM clone_sightings WHERE clone_id = ?1",
        [clone_id],
    )
    .map_err(map_err)?;
    tx.execute(
        "DELETE FROM temp.affected_items WHERE EXISTS
             (SELECT 1 FROM clone_sightings s WHERE s.evidence_id = affected_items.evidence_id)",
        [],
    )
    .map_err(map_err)?;
    tx.execute(
        "DELETE FROM revision_observations
         WHERE source_id IN (SELECT id FROM evidence_sources WHERE provider = 'local_git')
           AND revision_id IN (SELECT id FROM evidence_revisions WHERE evidence_id IN
                                   (SELECT evidence_id FROM temp.affected_items))",
        [],
    )
    .map_err(map_err)?;
    tx.execute(
        "DELETE FROM evidence_observations
         WHERE source_id IN (SELECT id FROM evidence_sources WHERE provider = 'local_git')
           AND evidence_id IN (SELECT evidence_id FROM temp.affected_items)",
        [],
    )
    .map_err(map_err)?;
    collect_unobserved(tx)
}

/// Deletes every item stored or observed in a remote repository, whichever source saw it,
/// and purges every clone that has it as a remote. `forget` deletes the rows; otherwise
/// they are flagged excluded.
fn purge_remote(
    tx: &Transaction<'_>,
    repo_id: i64,
    forget: bool,
) -> Result<PurgeSummary, StoreError> {
    let mut summary = PurgeSummary::default();
    summary.items_deleted += tx
        .execute(
            "DELETE FROM evidence_items WHERE id IN
               (SELECT evidence_id FROM evidence_revisions WHERE remote_repository_id = ?1
                UNION
                SELECT evidence_id FROM evidence_observations WHERE remote_repository_id = ?1)",
            [repo_id],
        )
        .map_err(map_err)?;
    let clones: Vec<i64> = {
        let mut stmt = tx
            .prepare("SELECT DISTINCT clone_id FROM clone_remotes WHERE remote_repository_id = ?1")
            .map_err(map_err)?;
        let rows = stmt
            .query_map([repo_id], |row| row.get(0))
            .map_err(map_err)?;
        rows.collect::<Result<_, _>>().map_err(map_err)?
    };
    for clone in &clones {
        summary.items_deleted += purge_clone_evidence(tx, *clone)?;
        finish_clone(tx, *clone, forget)?;
    }
    summary.clones_affected = clones.len();
    if forget {
        tx.execute("DELETE FROM remote_repositories WHERE id = ?1", [repo_id])
            .map_err(map_err)?;
    } else {
        tx.execute(
            "UPDATE remote_repositories SET excluded = 1 WHERE id = ?1",
            [repo_id],
        )
        .map_err(map_err)?;
    }
    Ok(summary)
}

fn finish_clone(tx: &Transaction<'_>, clone_id: i64, forget: bool) -> Result<(), StoreError> {
    let sql = if forget {
        "DELETE FROM local_clones WHERE id = ?1"
    } else {
        "UPDATE local_clones SET excluded = 1 WHERE id = ?1"
    };
    tx.execute(sql, [clone_id]).map_err(map_err)?;
    Ok(())
}

// --------------------------------------------------------------------------- evidence

/// Result of offering a revision to storage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordOutcome {
    /// Stored (or recognised); see [`RevisionOutcome`].
    Recorded(RevisionOutcome),
    /// Not stored: its repository or clone is excluded.
    SkippedExcluded,
}

/// An item's current revision with its sync state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredEvidence {
    /// The current revision.
    pub revision: EvidenceRevision,
    /// Operational state.
    pub state: EvidenceSyncState,
}

/// A logged sync run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncRun {
    /// Row id.
    pub id: SyncRunId,
    /// Source.
    pub source: EvidenceSourceId,
    /// Started.
    pub started_at: DateTime<Utc>,
    /// Ended, unless running.
    pub ended_at: Option<DateTime<Utc>>,
    /// Status.
    pub status: SyncRunStatus,
    /// Items returned by the source.
    pub items_seen: u64,
    /// New revisions stored.
    pub revisions_added: u64,
    /// Short error code, never a response body.
    pub error_code: Option<String>,
}

fn decode_revision(data: &str) -> rusqlite::Result<EvidenceRevision> {
    serde_json::from_str(data).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(
            0,
            rusqlite::types::Type::Text,
            Box::new(invalid(format!("stored revision rejected: {err}"))),
        )
    })
}

/// Checks that `run` is a running run of `source` and returns the source's provider.
fn check_run(
    tx: &Transaction<'_>,
    source: EvidenceSourceId,
    run: SyncRunId,
) -> Result<Provider, StoreError> {
    let found: Option<(i64, String, String)> = tx
        .query_row(
            "SELECT r.source_id, r.status, s.provider FROM sync_runs r
             JOIN evidence_sources s ON s.id = r.source_id WHERE r.id = ?1",
            [run.0],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(map_err)?;
    match found {
        Some((source_id, status, provider)) if source_id == source.0 && status == "running" => {
            parse_text(&provider).map_err(map_err)
        }
        Some(_) => Err(invalid(
            "sync run belongs to another source or has finished",
        )),
        None => Err(StoreError::NotFound {
            entity: "sync run",
            id: run.0,
        }),
    }
}

/// Stores one observation of a revision by `source` (ADR-0011): inserts the item if new
/// and a revision if its content is new (shared by every source that sees it), records
/// which revision this source observed, and updates sync state in every case. Identity
/// is immutable: a stored uid with another kind, provider or external id is rejected.
///
/// `repository_id` is the revision's own repository; `observed_in` where the source saw
/// it (the provider repository, or `None` for local Git).
fn record_in_tx(
    tx: &Transaction<'_>,
    source: EvidenceSourceId,
    run: SyncRunId,
    revision: &EvidenceRevision,
    repository_id: Option<i64>,
    observed_in: Option<i64>,
    at: DateTime<Utc>,
) -> Result<RevisionOutcome, StoreError> {
    let item = revision.item();
    let existing: Option<(i64, String, String, String)> = tx
        .query_row(
            "SELECT id, kind, provider, external_id FROM evidence_items WHERE uid = ?1",
            [item.uid().as_str()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()
        .map_err(map_err)?;
    let evidence_id = match existing {
        Some((id, kind, provider, external_id)) => {
            if kind != item.kind().as_str()
                || provider != item.provider().as_str()
                || external_id != item.external_id()
            {
                return Err(invalid(format!(
                    "evidence identity of {} cannot change",
                    item.uid()
                )));
            }
            id
        }
        None => {
            tx.execute(
                "INSERT INTO evidence_items (uid, kind, provider, external_id, first_recorded_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    item.uid().as_str(),
                    item.kind().as_str(),
                    item.provider().as_str(),
                    item.external_id(),
                    to_millis(at)
                ],
            )
            .map_err(map_err)?;
            tx.last_insert_rowid()
        }
    };

    let stored: Vec<(i64, String)> = {
        let mut stmt = tx
            .prepare("SELECT id, data FROM evidence_revisions WHERE evidence_id = ?1 ORDER BY id")
            .map_err(map_err)?;
        let rows = stmt
            .query_map([evidence_id], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(map_err)?;
        rows.collect::<Result<_, _>>().map_err(map_err)?
    };
    let mut stored_hashes = Vec::with_capacity(stored.len());
    let mut hash_ids = Vec::with_capacity(stored.len());
    for (id, data) in &stored {
        let hash = decode_revision(data)
            .map_err(map_err)?
            .content_hash()
            .clone();
        hash_ids.push((hash.clone(), *id));
        stored_hashes.push(hash);
    }
    let current_id: Option<i64> = tx
        .query_row(
            "SELECT current_revision_id FROM evidence_state WHERE evidence_id = ?1",
            [evidence_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_err)?;
    let current_hash = current_id.and_then(|cid| {
        hash_ids
            .iter()
            .find(|(_, id)| *id == cid)
            .map(|(hash, _)| hash.clone())
    });

    let outcome = RevisionOutcome::decide(&stored_hashes, current_hash.as_ref(), revision);
    let revision_id = if outcome.inserts_revision() {
        let data = serde_json::to_string(revision)
            .map_err(|err| invalid(format!("revision not serialisable: {err}")))?;
        tx.execute(
            "INSERT INTO evidence_revisions (evidence_id, recorded_at, format_version,
                 content_hash, occurred_at, remote_repository_id, change_request_uid,
                 actor_is_self, privacy_class, data)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                evidence_id,
                to_millis(at),
                revision.format_version(),
                revision.content_hash().as_str(),
                to_millis(revision.occurred_at()),
                repository_id,
                revision
                    .attributes()
                    .change_request()
                    .map(EvidenceUid::as_str),
                revision.actor().is_me(),
                revision.privacy_class().as_str(),
                data
            ],
        )
        .map_err(map_err)?;
        tx.last_insert_rowid()
    } else {
        hash_ids
            .iter()
            .find(|(hash, _)| hash == revision.content_hash())
            .map(|(_, id)| *id)
            .ok_or_else(|| invalid("known revision not found"))?
    };

    // Provenance: this source observed this revision of this item.
    tx.execute(
        "INSERT INTO revision_observations (revision_id, source_id, first_seen_at, last_seen_at)
         VALUES (?1, ?2, ?3, ?3)
         ON CONFLICT (revision_id, source_id) DO UPDATE SET
             last_seen_at = max(revision_observations.last_seen_at, excluded.last_seen_at)",
        params![revision_id, source.0, to_millis(at)],
    )
    .map_err(map_err)?;
    tx.execute(
        "INSERT INTO evidence_observations (evidence_id, source_id, revision_id, first_seen_at,
             last_seen_at, last_seen_run_id, remote_repository_id)
         VALUES (?1, ?2, ?3, ?4, ?4, ?5, ?6)
         ON CONFLICT (evidence_id, source_id) DO UPDATE SET
             revision_id = excluded.revision_id,
             last_seen_at = max(evidence_observations.last_seen_at, excluded.last_seen_at),
             last_seen_run_id = excluded.last_seen_run_id,
             remote_repository_id = coalesce(excluded.remote_repository_id,
                                             evidence_observations.remote_repository_id)",
        params![
            evidence_id,
            source.0,
            revision_id,
            to_millis(at),
            run.0,
            observed_in
        ],
    )
    .map_err(map_err)?;

    tx.execute(
        "INSERT INTO evidence_state (evidence_id, current_revision_id, last_seen_at,
             last_seen_run_id, upstream_status, not_seen_since)
         VALUES (?1, ?2, ?3, ?4, 'present', NULL)
         ON CONFLICT (evidence_id) DO UPDATE SET
             current_revision_id = excluded.current_revision_id,
             last_seen_at = max(evidence_state.last_seen_at, excluded.last_seen_at),
             last_seen_run_id = excluded.last_seen_run_id,
             upstream_status = 'present',
             not_seen_since = NULL",
        params![evidence_id, revision_id, to_millis(at), run.0],
    )
    .map_err(map_err)?;
    tx.execute(
        "UPDATE sync_runs SET items_seen = items_seen + 1,
             revisions_added = revisions_added + ?2 WHERE id = ?1",
        params![run.0, i64::from(outcome.inserts_revision())],
    )
    .map_err(map_err)?;
    Ok(outcome)
}

/// One source's observation of an item (ADR-0011).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidenceObservation {
    /// The observing source.
    pub source: EvidenceSourceId,
    /// The revision this source currently observes.
    pub revision: ContentHash,
    /// First observed by this source.
    pub first_seen_at: DateTime<Utc>,
    /// Last observed by this source.
    pub last_seen_at: DateTime<Utc>,
    /// The run that last observed it, while that run is kept.
    pub last_seen_run: Option<SyncRunId>,
    /// Where a provider source saw it; `None` for local Git (see the clone sightings).
    pub repository: Option<RemoteRepositoryKey>,
}

const STORED_SELECT: &str = "SELECT r.data, s.last_seen_at, s.last_seen_run_id, \
     s.upstream_status, s.not_seen_since \
     FROM evidence_state s \
     JOIN evidence_revisions r ON r.id = s.current_revision_id";

fn stored_from_row(row: &Row<'_>) -> rusqlite::Result<StoredEvidence> {
    let revision = decode_revision(&row.get::<_, String>(0)?)?;
    let upstream = match row.get::<_, Option<i64>>(4)? {
        Some(since) => UpstreamStatus::NotSeenSince {
            since: from_millis(since)?,
        },
        None => UpstreamStatus::Present,
    };
    let state = EvidenceSyncState {
        uid: revision.item().uid().clone(),
        current_revision: revision.content_hash().clone(),
        last_seen_at: from_millis(row.get(1)?)?,
        last_seen_run: row.get::<_, Option<i64>>(2)?.map(SyncRunId),
        upstream,
    };
    Ok(StoredEvidence { revision, state })
}

/// Error codes are short identifiers so a response body or token can never be logged
/// through them.
fn validate_error_code(code: &str) -> Result<(), StoreError> {
    let valid = !code.is_empty()
        && code.len() <= 64
        && code.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'.' | b'-')
        });
    if valid {
        Ok(())
    } else {
        Err(invalid("error codes are short lowercase identifiers"))
    }
}

impl SqliteStore {
    // ----- sources --------------------------------------------------------------------

    /// Adds a connection.
    ///
    /// # Errors
    /// [`StoreError`] on a constraint violation (for example a duplicate credential name)
    /// or backend failure.
    pub fn add_evidence_source(
        &mut self,
        source: &NewEvidenceSource,
        at: DateTime<Utc>,
    ) -> Result<EvidenceSourceId, StoreError> {
        if let Some(name) = &source.credential_name
            && credential_provider(source.provider) != Some(name.provider())
        {
            return Err(invalid("the credential name belongs to another provider"));
        }
        let (user_id, login) = match &source.account {
            Some(account) => (
                Some(to_i64(account.user_id, "user id")?),
                Some(account.login.clone()),
            ),
            None => (None, None),
        };
        write(&mut self.conn, self.options, |tx| {
            tx.execute(
                "INSERT INTO evidence_sources (provider, instance, base_url, account_user_id,
                     account_login, credential_name, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    source.provider.as_str(),
                    source.instance,
                    source.base_url,
                    user_id,
                    login,
                    source.credential_name.as_ref().map(CredentialName::as_str),
                    to_millis(at)
                ],
            )
            .map_err(map_err)?;
            Ok(EvidenceSourceId(tx.last_insert_rowid()))
        })
    }

    /// All connections.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure.
    pub fn evidence_sources(&self) -> Result<Vec<EvidenceSource>, StoreError> {
        let mut stmt = self
            .conn
            .prepare(&format!("{SOURCE_SELECT} ORDER BY id"))
            .map_err(map_err)?;
        let rows = stmt.query_map([], source_from_row).map_err(map_err)?;
        rows.collect::<Result<_, _>>().map_err(map_err)
    }

    /// Removes a source row and its observations (ADR-0011); the credential is handled by
    /// [`Self::remove_evidence_source`]. Evidence and revisions that another source still
    /// observes are kept; an item's state moves to its most recent remaining observation.
    /// Items no source observes any more are deleted, with their revisions; so are
    /// revisions no remaining source observed. Removing local Git also removes every
    /// clone sighting.
    pub(crate) fn purge_source(
        &mut self,
        source: EvidenceSourceId,
    ) -> Result<PurgeSummary, StoreError> {
        write(&mut self.conn, self.options, |tx| {
            let provider: Option<String> = tx
                .query_row(
                    "SELECT provider FROM evidence_sources WHERE id = ?1",
                    [source.0],
                    |row| row.get(0),
                )
                .optional()
                .map_err(map_err)?;
            let Some(provider) = provider else {
                return Err(StoreError::NotFound {
                    entity: "evidence source",
                    id: source.0,
                });
            };
            reset_affected(tx)?;
            tx.execute(
                "INSERT OR IGNORE INTO temp.affected_items
                 SELECT evidence_id FROM evidence_observations WHERE source_id = ?1
                 UNION
                 SELECT r.evidence_id FROM revision_observations ro
                 JOIN evidence_revisions r ON r.id = ro.revision_id WHERE ro.source_id = ?1",
                [source.0],
            )
            .map_err(map_err)?;
            if provider == Provider::LocalGit.as_str() {
                tx.execute("DELETE FROM clone_sightings", [])
                    .map_err(map_err)?;
            }
            tx.execute(
                "DELETE FROM revision_observations WHERE source_id = ?1",
                [source.0],
            )
            .map_err(map_err)?;
            tx.execute(
                "DELETE FROM evidence_observations WHERE source_id = ?1",
                [source.0],
            )
            .map_err(map_err)?;
            let items_deleted = collect_unobserved(tx)?;
            tx.execute("DELETE FROM evidence_sources WHERE id = ?1", [source.0])
                .map_err(map_err)?;
            Ok(PurgeSummary {
                items_deleted,
                clones_affected: 0,
            })
        })
    }

    // ----- repositories and clones ----------------------------------------------------

    /// Inserts a remote repository, or updates its provider facts. Facts already stored
    /// are kept when `repository` has none. A fork parent is stored as its own row.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure.
    pub fn upsert_remote_repository(
        &mut self,
        repository: &RemoteRepository,
        at: DateTime<Utc>,
    ) -> Result<RemoteRepositoryId, StoreError> {
        write(&mut self.conn, self.options, |tx| {
            let (id, _) = ensure_remote(tx, repository.key(), at)?;
            if let Some(hosted) = repository.hosting() {
                let parent = match &hosted.fork_parent {
                    Some(parent) => Some(ensure_remote(tx, parent, at)?.0),
                    None => None,
                };
                tx.execute(
                    "UPDATE remote_repositories SET provider = ?2, instance = ?3,
                         provider_repo_id = ?4, fork_parent_id = ?5, updated_at = ?6
                     WHERE id = ?1",
                    params![
                        id,
                        hosted.provider.as_str(),
                        hosted.instance,
                        to_i64(hosted.provider_id, "provider id")?,
                        parent,
                        to_millis(at)
                    ],
                )
                .map_err(map_err)?;
            }
            Ok(RemoteRepositoryId(id))
        })
    }

    /// A remote repository by key.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure or invalid stored data.
    pub fn remote_repository(
        &self,
        key: &RemoteRepositoryKey,
    ) -> Result<Option<StoredRemoteRepository>, StoreError> {
        self.conn
            .query_row(
                &format!(
                    "SELECT r.id, r.host, r.port, r.path, r.provider, r.instance,
                            r.provider_repo_id, p.host, p.port, p.path, r.excluded
                     FROM remote_repositories r
                     LEFT JOIN remote_repositories p ON p.id = r.fork_parent_id
                     WHERE r.{}",
                    "host = ?1 AND ifnull(r.port, 0) = ifnull(?2, 0) AND r.path = ?3"
                ),
                params![key.host(), key.port(), key.path()],
                |row| {
                    let key = key_from_row(row, 1)?;
                    let provider: Option<String> = row.get(4)?;
                    let repository = match provider {
                        Some(provider) => {
                            let fork_parent = match row.get::<_, Option<String>>(7)? {
                                Some(_) => Some(key_from_row(row, 7)?),
                                None => None,
                            };
                            let hosted = HostedRepository {
                                provider: parse_text::<HostedProvider>(&provider)?,
                                instance: row.get(5)?,
                                provider_id: to_u64(row.get(6)?, "provider id")?,
                                fork_parent,
                            };
                            RemoteRepository::hosted(key, hosted).map_err(|err| {
                                rusqlite::Error::FromSqlConversionFailure(
                                    0,
                                    rusqlite::types::Type::Integer,
                                    Box::new(invalid(err.to_string())),
                                )
                            })?
                        }
                        None => RemoteRepository::new(key),
                    };
                    Ok(StoredRemoteRepository {
                        id: RemoteRepositoryId(row.get(0)?),
                        repository,
                        excluded: row.get(10)?,
                    })
                },
            )
            .optional()
            .map_err(map_err)
    }

    /// Excludes a remote repository (creating the row if it is not known yet, so it is
    /// never collected): deletes all its evidence and excludes every local clone that
    /// has it as a remote, with that clone's commits.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure.
    pub fn exclude_remote_repository(
        &mut self,
        key: &RemoteRepositoryKey,
        at: DateTime<Utc>,
    ) -> Result<PurgeSummary, StoreError> {
        write(&mut self.conn, self.options, |tx| {
            let (id, _) = ensure_remote(tx, key, at)?;
            purge_remote(tx, id, false)
        })
    }

    /// Forgets a remote repository: deletes its evidence, the local clones that have it
    /// as a remote (with their commits), and the repository row. It may be rediscovered.
    ///
    /// # Errors
    /// [`StoreError::NotFound`] when the repository is not stored.
    pub fn forget_remote_repository(
        &mut self,
        key: &RemoteRepositoryKey,
    ) -> Result<PurgeSummary, StoreError> {
        write(&mut self.conn, self.options, |tx| {
            let (id, _) = find_remote(tx, key)?.ok_or(StoreError::NotFound {
                entity: "remote repository",
                id: 0,
            })?;
            purge_remote(tx, id, true)
        })
    }

    /// Inserts or updates a local clone and replaces its remotes. A clone whose remotes
    /// include an excluded repository is excluded too.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure.
    pub fn upsert_local_clone(
        &mut self,
        clone: &LocalClone,
        at: DateTime<Utc>,
    ) -> Result<LocalCloneRowId, StoreError> {
        let roots: Vec<&str> = clone.root_commits().iter().map(CommitSha::as_str).collect();
        let roots = serde_json::to_string(&roots)
            .map_err(|err| invalid(format!("root commits not serialisable: {err}")))?;
        write(&mut self.conn, self.options, |tx| {
            tx.execute(
                "INSERT INTO local_clones (worktree_key, worktree_path, git_dir, root_commits,
                     created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?5)
                 ON CONFLICT (worktree_key) DO UPDATE SET
                     worktree_path = excluded.worktree_path, git_dir = excluded.git_dir,
                     root_commits = excluded.root_commits, updated_at = excluded.updated_at",
                params![
                    clone.id().as_str(),
                    clone.worktree_path(),
                    clone.git_dir(),
                    roots,
                    to_millis(at)
                ],
            )
            .map_err(map_err)?;
            let (clone_id, _) = clone_row(tx, clone.id())?
                .ok_or_else(|| invalid("clone vanished during upsert"))?;
            tx.execute("DELETE FROM clone_remotes WHERE clone_id = ?1", [clone_id])
                .map_err(map_err)?;
            let mut any_excluded = false;
            for (name, key) in clone.remotes() {
                let (repo_id, excluded) = ensure_remote(tx, key, at)?;
                any_excluded |= excluded;
                tx.execute(
                    "INSERT INTO clone_remotes (clone_id, remote_name, remote_repository_id)
                     VALUES (?1, ?2, ?3)",
                    params![clone_id, name, repo_id],
                )
                .map_err(map_err)?;
            }
            if any_excluded {
                purge_clone_evidence(tx, clone_id)?;
                finish_clone(tx, clone_id, false)?;
            }
            Ok(LocalCloneRowId(clone_id))
        })
    }

    /// A local clone by id.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure or invalid stored data.
    pub fn local_clone(&self, id: &LocalCloneId) -> Result<Option<StoredLocalClone>, StoreError> {
        let Some((row_id, excluded)) = clone_row(&self.conn, id)? else {
            return Ok(None);
        };
        let (path, git_dir, roots): (String, String, String) = self
            .conn
            .query_row(
                "SELECT worktree_path, git_dir, root_commits FROM local_clones WHERE id = ?1",
                [row_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .map_err(map_err)?;
        let roots: Vec<String> =
            serde_json::from_str(&roots).map_err(|err| invalid(format!("root commits: {err}")))?;
        let roots = roots
            .iter()
            .map(|sha| CommitSha::parse(sha).map_err(|err| invalid(err.to_string())))
            .collect::<Result<BTreeSet<_>, _>>()?;
        let mut stmt = self
            .conn
            .prepare(
                "SELECT c.remote_name, r.host, r.port, r.path FROM clone_remotes c
                 JOIN remote_repositories r ON r.id = c.remote_repository_id
                 WHERE c.clone_id = ?1",
            )
            .map_err(map_err)?;
        let remotes = stmt
            .query_map([row_id], |row| {
                Ok((row.get::<_, String>(0)?, key_from_row(row, 1)?))
            })
            .map_err(map_err)?
            .collect::<Result<_, _>>()
            .map_err(map_err)?;
        let clone = LocalClone::new(&path, &git_dir, roots, remotes)
            .map_err(|err| invalid(err.to_string()))?;
        Ok(Some(StoredLocalClone {
            id: LocalCloneRowId(row_id),
            clone,
            excluded,
        }))
    }

    /// Excludes a local clone: deletes its sightings and every commit no longer seen in
    /// another clone, and flags it so it is never collected.
    ///
    /// # Errors
    /// [`StoreError::NotFound`] when the clone is not stored.
    pub fn exclude_local_clone(&mut self, id: &LocalCloneId) -> Result<PurgeSummary, StoreError> {
        self.purge_clone(id, false)
    }

    /// Forgets a local clone: like exclusion, but the row is deleted so it may be
    /// rediscovered.
    ///
    /// # Errors
    /// [`StoreError::NotFound`] when the clone is not stored.
    pub fn forget_local_clone(&mut self, id: &LocalCloneId) -> Result<PurgeSummary, StoreError> {
        self.purge_clone(id, true)
    }

    fn purge_clone(&mut self, id: &LocalCloneId, forget: bool) -> Result<PurgeSummary, StoreError> {
        write(&mut self.conn, self.options, |tx| {
            let (row_id, _) = clone_row(tx, id)?.ok_or(StoreError::NotFound {
                entity: "local clone",
                id: 0,
            })?;
            let items_deleted = purge_clone_evidence(tx, row_id)?;
            finish_clone(tx, row_id, forget)?;
            Ok(PurgeSummary {
                items_deleted,
                clones_affected: 1,
            })
        })
    }

    // ----- sync runs and cursors ------------------------------------------------------

    /// Starts a sync run for a source.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure (including an unknown source).
    pub fn start_sync_run(
        &mut self,
        source: EvidenceSourceId,
        at: DateTime<Utc>,
    ) -> Result<SyncRunId, StoreError> {
        write(&mut self.conn, self.options, |tx| {
            tx.execute(
                "INSERT INTO sync_runs (source_id, started_at, status) VALUES (?1, ?2, 'running')",
                params![source.0, to_millis(at)],
            )
            .map_err(map_err)?;
            Ok(SyncRunId(tx.last_insert_rowid()))
        })
    }

    /// Finishes a running sync run.
    ///
    /// # Errors
    /// [`StoreError::InvalidData`] for `Running`, an error code on an `Ok` run, a
    /// malformed error code, or a run that is not running.
    pub fn finish_sync_run(
        &mut self,
        run: SyncRunId,
        status: SyncRunStatus,
        at: DateTime<Utc>,
        error_code: Option<&str>,
    ) -> Result<(), StoreError> {
        if status == SyncRunStatus::Running {
            return Err(invalid("a finished run needs a final status"));
        }
        if let Some(code) = error_code {
            validate_error_code(code)?;
        }
        write(&mut self.conn, self.options, |tx| {
            let changed = tx
                .execute(
                    "UPDATE sync_runs SET status = ?2, ended_at = ?3, error_code = ?4
                     WHERE id = ?1 AND status = 'running'",
                    params![run.0, status.as_str(), to_millis(at), error_code],
                )
                .map_err(map_err)?;
            if changed == 0 {
                return Err(invalid("sync run is unknown or already finished"));
            }
            Ok(())
        })
    }

    /// A sync run by id.
    ///
    /// # Errors
    /// [`StoreError::NotFound`] when unknown.
    pub fn sync_run(&self, run: SyncRunId) -> Result<SyncRun, StoreError> {
        self.conn
            .query_row(
                "SELECT id, source_id, started_at, ended_at, status, items_seen,
                        revisions_added, error_code FROM sync_runs WHERE id = ?1",
                [run.0],
                |row| {
                    Ok(SyncRun {
                        id: SyncRunId(row.get(0)?),
                        source: EvidenceSourceId(row.get(1)?),
                        started_at: from_millis(row.get(2)?)?,
                        ended_at: row.get::<_, Option<i64>>(3)?.map(from_millis).transpose()?,
                        status: parse_text(&row.get::<_, String>(4)?)?,
                        items_seen: to_u64(row.get(5)?, "items seen")?,
                        revisions_added: to_u64(row.get(6)?, "revisions added")?,
                        error_code: row.get(7)?,
                    })
                },
            )
            .optional()
            .map_err(map_err)?
            .ok_or(StoreError::NotFound {
                entity: "sync run",
                id: run.0,
            })
    }

    /// Sets where a sync of `scope` resumes. Call only after the data it covers is stored.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure.
    pub fn set_sync_cursor(
        &mut self,
        source: EvidenceSourceId,
        scope: &str,
        value: &str,
        at: DateTime<Utc>,
    ) -> Result<(), StoreError> {
        write(&mut self.conn, self.options, |tx| {
            tx.execute(
                "INSERT INTO sync_cursors (source_id, scope, value, updated_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (source_id, scope) DO UPDATE SET
                     value = excluded.value, updated_at = excluded.updated_at",
                params![source.0, scope, value, to_millis(at)],
            )
            .map_err(map_err)?;
            Ok(())
        })
    }

    /// Where a sync of `scope` resumes.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure.
    pub fn sync_cursor(
        &self,
        source: EvidenceSourceId,
        scope: &str,
    ) -> Result<Option<String>, StoreError> {
        self.conn
            .query_row(
                "SELECT value FROM sync_cursors WHERE source_id = ?1 AND scope = ?2",
                params![source.0, scope],
                |row| row.get(0),
            )
            .optional()
            .map_err(map_err)
    }

    // ----- evidence -------------------------------------------------------------------

    /// Records a provider item (anything but a commit) observed by `source` in `run` at
    /// `at`. The source must be of the item's provider.
    ///
    /// Identical content adds no revision, whichever source sends it; changed content adds
    /// one; content equal to an earlier revision makes that one current again. The
    /// source's observation and sync state are updated in every case. Items of an
    /// excluded repository are not stored.
    ///
    /// # Errors
    /// [`StoreError::InvalidData`] for a commit (use [`Self::record_commit`] or
    /// [`Self::record_hosted_commit`]), a source of another provider, a run of another
    /// source or not running, or a changed identity; backend failures.
    pub fn record_evidence(
        &mut self,
        source: EvidenceSourceId,
        run: SyncRunId,
        revision: &EvidenceRevision,
        at: DateTime<Utc>,
    ) -> Result<RecordOutcome, StoreError> {
        if revision.item().kind() == EvidenceKind::Commit {
            return Err(invalid(
                "commits are recorded with record_commit or record_hosted_commit",
            ));
        }
        let Some(RepositoryRef::Remote(key)) = revision.repository() else {
            return Err(invalid("provider evidence needs a remote repository"));
        };
        let key = key.clone();
        write(&mut self.conn, self.options, |tx| {
            let provider = check_run(tx, source, run)?;
            if provider != revision.item().provider() {
                return Err(invalid("the source is of another provider than the item"));
            }
            let (repo_id, excluded) = ensure_remote(tx, &key, at)?;
            if excluded {
                return Ok(RecordOutcome::SkippedExcluded);
            }
            record_in_tx(tx, source, run, revision, Some(repo_id), Some(repo_id), at)
                .map(RecordOutcome::Recorded)
        })
    }

    /// Records a commit observed by the local Git source together with where it was seen,
    /// in one transaction. Commits from an excluded clone are not stored.
    ///
    /// # Errors
    /// [`StoreError::NotFound`] for an unknown clone; [`StoreError::InvalidData`] for a
    /// non-commit, a source that is not local Git, a sighting of another commit, or an
    /// invalid run.
    pub fn record_commit(
        &mut self,
        source: EvidenceSourceId,
        run: SyncRunId,
        revision: &EvidenceRevision,
        sighting: &CloneSighting,
    ) -> Result<RecordOutcome, StoreError> {
        if revision.item().kind() != EvidenceKind::Commit {
            return Err(invalid("record_commit only records commits"));
        }
        if revision.item().external_id() != sighting.commit.as_str() {
            return Err(invalid("the sighting is of another commit"));
        }
        write(&mut self.conn, self.options, |tx| {
            if check_run(tx, source, run)? != Provider::LocalGit {
                return Err(invalid("clone sightings come from the local Git source"));
            }
            let (clone_id, excluded) =
                clone_row(tx, &sighting.clone)?.ok_or(StoreError::NotFound {
                    entity: "local clone",
                    id: 0,
                })?;
            if excluded {
                return Ok(RecordOutcome::SkippedExcluded);
            }
            let outcome = record_in_tx(tx, source, run, revision, None, None, sighting.seen_at)?;
            tx.execute(
                "INSERT INTO clone_sightings (evidence_id, clone_id, ref_name, first_seen_at,
                     last_seen_at)
                 SELECT id, ?2, ?3, ?4, ?4 FROM evidence_items WHERE uid = ?1
                 ON CONFLICT (evidence_id, clone_id, ref_name) DO UPDATE SET
                     last_seen_at = max(clone_sightings.last_seen_at, excluded.last_seen_at)",
                params![
                    revision.item().uid().as_str(),
                    clone_id,
                    sighting.ref_name,
                    to_millis(sighting.seen_at)
                ],
            )
            .map_err(map_err)?;
            Ok(RecordOutcome::Recorded(outcome))
        })
    }

    /// Records a commit observed by a provider source (GitHub or GitLab) in `repository`,
    /// for example as a commit of a pull request. The commit is the same item, and the
    /// same revision when its content matches, as the one local Git sees. Commits of an
    /// excluded repository are not stored.
    ///
    /// # Errors
    /// [`StoreError::InvalidData`] for a non-commit, a local Git source, or an invalid run.
    pub fn record_hosted_commit(
        &mut self,
        source: EvidenceSourceId,
        run: SyncRunId,
        revision: &EvidenceRevision,
        repository: &RemoteRepositoryKey,
        at: DateTime<Utc>,
    ) -> Result<RecordOutcome, StoreError> {
        if revision.item().kind() != EvidenceKind::Commit {
            return Err(invalid("record_hosted_commit only records commits"));
        }
        write(&mut self.conn, self.options, |tx| {
            if check_run(tx, source, run)? == Provider::LocalGit {
                return Err(invalid("local Git commits are recorded with record_commit"));
            }
            let (repo_id, excluded) = ensure_remote(tx, repository, at)?;
            if excluded {
                return Ok(RecordOutcome::SkippedExcluded);
            }
            record_in_tx(tx, source, run, revision, None, Some(repo_id), at)
                .map(RecordOutcome::Recorded)
        })
    }

    /// Every source's current observation of an item, by source.
    ///
    /// # Errors
    /// [`StoreError::InvalidData`] if a stored revision fails validation.
    pub fn evidence_observations(
        &self,
        uid: &EvidenceUid,
    ) -> Result<Vec<EvidenceObservation>, StoreError> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT o.source_id, r.data, o.first_seen_at, o.last_seen_at,
                        o.last_seen_run_id, rr.host, rr.port, rr.path
                 FROM evidence_observations o
                 JOIN evidence_items i ON i.id = o.evidence_id
                 JOIN evidence_revisions r ON r.id = o.revision_id
                 LEFT JOIN remote_repositories rr ON rr.id = o.remote_repository_id
                 WHERE i.uid = ?1 ORDER BY o.source_id",
            )
            .map_err(map_err)?;
        let rows = stmt
            .query_map([uid.as_str()], |row| {
                let repository = match row.get::<_, Option<String>>(5)? {
                    Some(_) => Some(key_from_row(row, 5)?),
                    None => None,
                };
                Ok(EvidenceObservation {
                    source: EvidenceSourceId(row.get(0)?),
                    revision: decode_revision(&row.get::<_, String>(1)?)?
                        .content_hash()
                        .clone(),
                    first_seen_at: from_millis(row.get(2)?)?,
                    last_seen_at: from_millis(row.get(3)?)?,
                    last_seen_run: row.get::<_, Option<i64>>(4)?.map(SyncRunId),
                    repository,
                })
            })
            .map_err(map_err)?;
        rows.collect::<Result<_, _>>().map_err(map_err)
    }

    /// Every revision of an item, oldest first, with the sources that observed it.
    ///
    /// # Errors
    /// [`StoreError::InvalidData`] if a stored revision fails validation.
    pub fn revision_provenance(
        &self,
        uid: &EvidenceUid,
    ) -> Result<Vec<(ContentHash, Vec<EvidenceSourceId>)>, StoreError> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT r.id, r.data, ro.source_id FROM evidence_revisions r
                 JOIN evidence_items i ON i.id = r.evidence_id
                 LEFT JOIN revision_observations ro ON ro.revision_id = r.id
                 WHERE i.uid = ?1 ORDER BY r.id, ro.source_id",
            )
            .map_err(map_err)?;
        let rows = stmt
            .query_map([uid.as_str()], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                ))
            })
            .map_err(map_err)?;
        let mut provenance: Vec<(i64, ContentHash, Vec<EvidenceSourceId>)> = Vec::new();
        for row in rows {
            let (id, data, source) = row.map_err(map_err)?;
            if provenance.last().is_none_or(|(last, _, _)| *last != id) {
                let hash = decode_revision(&data)
                    .map_err(map_err)?
                    .content_hash()
                    .clone();
                provenance.push((id, hash, Vec::new()));
            }
            if let (Some(source), Some((_, _, sources))) = (source, provenance.last_mut()) {
                sources.push(EvidenceSourceId(source));
            }
        }
        Ok(provenance
            .into_iter()
            .map(|(_, hash, sources)| (hash, sources))
            .collect())
    }

    /// Marks items no longer returned upstream. Their evidence is kept.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure.
    pub fn mark_not_seen(
        &mut self,
        uids: &[EvidenceUid],
        at: DateTime<Utc>,
    ) -> Result<usize, StoreError> {
        write(&mut self.conn, self.options, |tx| {
            let mut changed = 0;
            for uid in uids {
                changed += tx
                    .execute(
                        "UPDATE evidence_state SET upstream_status = 'not_seen_since',
                             not_seen_since = ?2
                         WHERE upstream_status = 'present'
                           AND evidence_id = (SELECT id FROM evidence_items WHERE uid = ?1)",
                        params![uid.as_str(), to_millis(at)],
                    )
                    .map_err(map_err)?;
            }
            Ok(changed)
        })
    }

    /// Every revision of an item, oldest first.
    ///
    /// # Errors
    /// [`StoreError::InvalidData`] if a stored revision fails validation.
    pub fn evidence_history(&self, uid: &EvidenceUid) -> Result<Vec<EvidenceRevision>, StoreError> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT r.data FROM evidence_revisions r
                 JOIN evidence_items i ON i.id = r.evidence_id
                 WHERE i.uid = ?1 ORDER BY r.id",
            )
            .map_err(map_err)?;
        let rows = stmt
            .query_map([uid.as_str()], |row| {
                decode_revision(&row.get::<_, String>(0)?)
            })
            .map_err(map_err)?;
        rows.collect::<Result<_, _>>().map_err(map_err)
    }

    /// An item's current revision and sync state.
    ///
    /// # Errors
    /// [`StoreError::InvalidData`] if the stored revision fails validation.
    pub fn current_evidence(
        &self,
        uid: &EvidenceUid,
    ) -> Result<Option<StoredEvidence>, StoreError> {
        self.conn
            .query_row(
                &format!(
                    "{STORED_SELECT} JOIN evidence_items i ON i.id = s.evidence_id WHERE i.uid = ?1"
                ),
                [uid.as_str()],
                stored_from_row,
            )
            .optional()
            .map_err(map_err)
    }

    /// Current evidence that occurred in `[start, end)`, oldest first.
    ///
    /// # Errors
    /// [`StoreError::InvalidData`] if a stored revision fails validation.
    pub fn current_evidence_between(
        &self,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<Vec<StoredEvidence>, StoreError> {
        let mut stmt = self
            .conn
            .prepare(&format!(
                "{STORED_SELECT} WHERE r.occurred_at >= ?1 AND r.occurred_at < ?2
                 ORDER BY r.occurred_at, r.id"
            ))
            .map_err(map_err)?;
        let rows = stmt
            .query_map(params![to_millis(start), to_millis(end)], stored_from_row)
            .map_err(map_err)?;
        rows.collect::<Result<_, _>>().map_err(map_err)
    }

    /// Where a commit was seen.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure.
    pub fn clone_sightings(&self, sha: &CommitSha) -> Result<Vec<CloneSighting>, StoreError> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT c.worktree_key, s.ref_name, s.last_seen_at FROM clone_sightings s
                 JOIN evidence_items i ON i.id = s.evidence_id
                 JOIN local_clones c ON c.id = s.clone_id
                 WHERE i.uid = ?1 ORDER BY c.worktree_key, s.ref_name",
            )
            .map_err(map_err)?;
        let uid = format!("git:commit:{sha}");
        let rows = stmt
            .query_map([uid], |row| {
                Ok((row.get::<_, String>(0)?, row.get(1)?, row.get(2)?))
            })
            .map_err(map_err)?;
        let mut sightings = Vec::new();
        for row in rows {
            let (clone, ref_name, seen): (String, String, i64) = row.map_err(map_err)?;
            sightings.push(CloneSighting {
                commit: sha.clone(),
                clone: LocalCloneId::from_worktree_path(&clone)
                    .map_err(|e| invalid(e.to_string()))?,
                ref_name,
                seen_at: from_millis(seen).map_err(map_err)?,
            });
        }
        Ok(sightings)
    }

    // ----- projects -------------------------------------------------------------------

    /// Creates a project. Names are unique, case-insensitively.
    ///
    /// # Errors
    /// [`StoreError`] on a duplicate or blank name, or backend failure.
    pub fn create_project(
        &mut self,
        name: &str,
        at: DateTime<Utc>,
    ) -> Result<ProjectId, StoreError> {
        write(&mut self.conn, self.options, |tx| {
            tx.execute(
                "INSERT INTO projects (name, created_at) VALUES (?1, ?2)",
                params![name.trim(), to_millis(at)],
            )
            .map_err(map_err)?;
            Ok(ProjectId(tx.last_insert_rowid()))
        })
    }

    /// Deletes a project with its repository links and overrides. Evidence is untouched.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure.
    pub fn delete_project(&mut self, project: ProjectId) -> Result<(), StoreError> {
        write(&mut self.conn, self.options, |tx| {
            tx.execute("DELETE FROM projects WHERE id = ?1", [project.0])
                .map_err(map_err)?;
            Ok(())
        })
    }

    /// Links a repository (remote, or local-only clone) to a project.
    ///
    /// # Errors
    /// [`StoreError::NotFound`] for an unknown local clone; backend failures.
    pub fn link_project_repository(
        &mut self,
        project: ProjectId,
        repository: &RepositoryRef,
        at: DateTime<Utc>,
    ) -> Result<(), StoreError> {
        write(&mut self.conn, self.options, |tx| {
            match repository {
                RepositoryRef::Remote(key) => {
                    let (repo_id, _) = ensure_remote(tx, key, at)?;
                    tx.execute(
                        "INSERT OR IGNORE INTO project_repositories (project_id, remote_repository_id)
                         VALUES (?1, ?2)",
                        params![project.0, repo_id],
                    )
                    .map_err(map_err)?;
                }
                RepositoryRef::LocalOnly(clone) => {
                    let (clone_id, _) = clone_row(tx, clone)?.ok_or(StoreError::NotFound {
                        entity: "local clone",
                        id: 0,
                    })?;
                    tx.execute(
                        "INSERT OR IGNORE INTO project_repositories (project_id, local_clone_id)
                         VALUES (?1, ?2)",
                        params![project.0, clone_id],
                    )
                    .map_err(map_err)?;
                }
            }
            Ok(())
        })
    }

    /// Removes a repository link from a project.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure.
    pub fn unlink_project_repository(
        &mut self,
        project: ProjectId,
        repository: &RepositoryRef,
    ) -> Result<(), StoreError> {
        write(&mut self.conn, self.options, |tx| {
            match repository {
                RepositoryRef::Remote(key) => {
                    if let Some((repo_id, _)) = find_remote(tx, key)? {
                        tx.execute(
                            "DELETE FROM project_repositories
                             WHERE project_id = ?1 AND remote_repository_id = ?2",
                            params![project.0, repo_id],
                        )
                        .map_err(map_err)?;
                    }
                }
                RepositoryRef::LocalOnly(clone) => {
                    if let Some((clone_id, _)) = clone_row(tx, clone)? {
                        tx.execute(
                            "DELETE FROM project_repositories
                             WHERE project_id = ?1 AND local_clone_id = ?2",
                            params![project.0, clone_id],
                        )
                        .map_err(map_err)?;
                    }
                }
            }
            Ok(())
        })
    }

    /// Assigns one evidence item to a project by hand. Wins over repository links.
    ///
    /// # Errors
    /// [`StoreError::NotFound`] for an unknown item; backend failures.
    pub fn set_project_override(
        &mut self,
        uid: &EvidenceUid,
        project: ProjectId,
        at: DateTime<Utc>,
    ) -> Result<(), StoreError> {
        write(&mut self.conn, self.options, |tx| {
            let changed = tx
                .execute(
                    "INSERT INTO evidence_project_overrides (evidence_id, project_id, created_at)
                     SELECT id, ?2, ?3 FROM evidence_items WHERE uid = ?1
                     ON CONFLICT (evidence_id) DO UPDATE SET
                         project_id = excluded.project_id, created_at = excluded.created_at",
                    params![uid.as_str(), project.0, to_millis(at)],
                )
                .map_err(map_err)?;
            if changed == 0 {
                return Err(StoreError::NotFound {
                    entity: "evidence item",
                    id: 0,
                });
            }
            Ok(())
        })
    }

    /// Removes a manual assignment.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure.
    pub fn clear_project_override(&mut self, uid: &EvidenceUid) -> Result<(), StoreError> {
        write(&mut self.conn, self.options, |tx| {
            tx.execute(
                "DELETE FROM evidence_project_overrides
                 WHERE evidence_id = (SELECT id FROM evidence_items WHERE uid = ?1)",
                [uid.as_str()],
            )
            .map_err(map_err)?;
            Ok(())
        })
    }

    /// Resolves an item's project when read (ADR-0008): a manual override wins;
    /// otherwise the projects linked to its repositories decide, and more than one stays
    /// ambiguous. For a commit, the repositories are those of the non-excluded clones it
    /// was seen in. `None` for an unknown item.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure or invalid stored data.
    pub fn resolve_project(
        &self,
        uid: &EvidenceUid,
    ) -> Result<Option<ProjectResolution>, StoreError> {
        let Some(stored) = self.current_evidence(uid)? else {
            return Ok(None);
        };
        let mut map = ProjectMap::default();
        {
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT pr.project_id, r.host, r.port, r.path, c.worktree_key
                     FROM project_repositories pr
                     LEFT JOIN remote_repositories r ON r.id = pr.remote_repository_id
                     LEFT JOIN local_clones c ON c.id = pr.local_clone_id",
                )
                .map_err(map_err)?;
            let rows = stmt
                .query_map([], |row| {
                    let project = ProjectId(row.get(0)?);
                    let repository = match row.get::<_, Option<String>>(1)? {
                        Some(_) => RepositoryRef::Remote(key_from_row(row, 1)?),
                        None => {
                            let key: String = row.get(4)?;
                            RepositoryRef::LocalOnly(
                                LocalCloneId::from_worktree_path(&key).map_err(|err| {
                                    rusqlite::Error::FromSqlConversionFailure(
                                        4,
                                        rusqlite::types::Type::Text,
                                        Box::new(invalid(err.to_string())),
                                    )
                                })?,
                            )
                        }
                    };
                    Ok((project, repository))
                })
                .map_err(map_err)?;
            for row in rows {
                let (project, repository) = row.map_err(map_err)?;
                map.link_repository(project, repository);
            }
        }
        let manual: Option<i64> = self
            .conn
            .query_row(
                "SELECT o.project_id FROM evidence_project_overrides o
                 JOIN evidence_items i ON i.id = o.evidence_id WHERE i.uid = ?1",
                [uid.as_str()],
                |row| row.get(0),
            )
            .optional()
            .map_err(map_err)?;
        if let Some(project) = manual {
            map.set_override(uid.clone(), ProjectId(project));
        }

        let mut sighting_repositories = Vec::new();
        if stored.revision.item().kind() == EvidenceKind::Commit {
            let clones: Vec<String> = {
                let mut stmt = self
                    .conn
                    .prepare(
                        "SELECT DISTINCT c.worktree_key FROM clone_sightings s
                         JOIN evidence_items i ON i.id = s.evidence_id
                         JOIN local_clones c ON c.id = s.clone_id
                         WHERE i.uid = ?1 AND c.excluded = 0",
                    )
                    .map_err(map_err)?;
                let rows = stmt
                    .query_map([uid.as_str()], |row| row.get(0))
                    .map_err(map_err)?;
                rows.collect::<Result<_, _>>().map_err(map_err)?
            };
            for key in clones {
                let id =
                    LocalCloneId::from_worktree_path(&key).map_err(|e| invalid(e.to_string()))?;
                if let Some(clone) = self.local_clone(&id)? {
                    sighting_repositories.extend(clone.clone.repository_refs());
                }
            }
            // Repositories a provider source saw the commit in.
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT DISTINCT rr.host, rr.port, rr.path FROM evidence_observations o
                     JOIN evidence_items i ON i.id = o.evidence_id
                     JOIN remote_repositories rr ON rr.id = o.remote_repository_id
                     WHERE i.uid = ?1 AND rr.excluded = 0",
                )
                .map_err(map_err)?;
            let hosted = stmt
                .query_map([uid.as_str()], |row| key_from_row(row, 0))
                .map_err(map_err)?;
            for key in hosted {
                sighting_repositories.push(RepositoryRef::Remote(key.map_err(map_err)?));
            }
        }
        Ok(Some(map.resolve(&stored.revision, &sighting_repositories)))
    }
}
