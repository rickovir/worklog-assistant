//! Your development activity for an export with it (schema 1.2, Stage 12.1): your own
//! events on the exported days, as current evidence revisions, and the repositories they
//! use. Read on the connection of the export snapshot, so it describes the same state as
//! the records and decisions.
//!
//! What is returned here is still the stored evidence: it carries hosts, full SHAs,
//! URLs, bodies and file paths. The exporter decides which fields reach the file; this
//! read only decides **which events** do:
//! - only yours ([`worklog_evidence::Actor::Me`]), never other people's;
//! - only those whose `occurred_at` falls in one of the exported days;
//! - never one of an excluded repository or clone (exclusion purges them; the flags are
//!   checked again here, so a row left behind cannot leak).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use chrono::NaiveDate;
use rusqlite::Connection;
use worklog_core::{DayWindow, StoreError};
use worklog_evidence::{
    EvidenceAttributes, EvidenceKind, EvidenceRevision, EvidenceUid, HostedProvider, ProjectId,
    ProjectResolution, RemoteRepositoryKey, RepositoryRef,
};

use crate::connection::map_err;
use crate::convert::parse_text;
use crate::evidence::{current_evidence_between_in, current_evidence_in, key_from_row};
use crate::projects::{clone_infos, repository_links};
use crate::store::SqliteStore;

/// One of your events on an exported day.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivityEvent {
    /// The exported day its `occurred_at` falls in.
    pub date: NaiveDate,
    /// Its current revision (always yours).
    pub revision: EvidenceRevision,
    /// Its project, when it resolves to exactly one (as in the Day review).
    pub project: Option<ProjectId>,
    /// The repository it happened in, one of [`DevelopmentActivity::repositories`]:
    /// a provider item's repository; for a commit, the repository of a clone it was
    /// seen in (preferring one linked to its project), `None` when none is known.
    pub repository: Option<RepositoryRef>,
}

/// A repository one of the events uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivityRepository {
    /// Its identity. A remote key carries the host and a local-only clone its folder:
    /// the exporter writes neither.
    pub repository: RepositoryRef,
    /// The provider that hosts it, when a provider source has synced it.
    pub provider: Option<HostedProvider>,
    /// The project it is linked to, if any.
    pub project: Option<ProjectId>,
}

/// Your events of the exported days and the repositories they use.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DevelopmentActivity {
    /// Oldest first (ties by stored revision id).
    pub events: Vec<ActivityEvent>,
    /// Every repository an event uses, once each, ordered by identity.
    pub repositories: Vec<ActivityRepository>,
    /// The current revision of each pull or merge request that a review, approval,
    /// comment or review request among the events refers to, when stored, by uid. Its
    /// author may be someone else (you reviewed their request): the exporter takes only
    /// the request's number, title, state and branches from it.
    pub change_requests: Vec<EvidenceRevision>,
}

/// What is stored about a remote repository that the read needs.
struct RemoteFacts {
    provider: Option<HostedProvider>,
    excluded: bool,
}

impl SqliteStore {
    /// Your events of `days` and their repositories, on `conn` (this store's connection
    /// or its open transaction). Project resolution reads on `self.conn`, the connection
    /// `conn` belongs to, so it is part of the same transaction.
    pub(crate) fn development_activity_in(
        &self,
        conn: &Connection,
        days: &[DayWindow],
    ) -> Result<DevelopmentActivity, StoreError> {
        let (Some(first), Some(last)) = (days.first(), days.last()) else {
            return Ok(DevelopmentActivity::default());
        };
        let day_of = |revision: &EvidenceRevision| {
            let at = revision.occurred_at();
            days.iter()
                .find(|d| at >= d.start && at < d.end)
                .map(|d| d.date)
        };
        let mine: Vec<(NaiveDate, EvidenceRevision)> =
            current_evidence_between_in(conn, first.start, last.end.max(first.start))?
                .into_iter()
                .map(|stored| stored.revision)
                .filter(|revision| revision.actor().is_me())
                .filter_map(|revision| day_of(&revision).map(|date| (date, revision)))
                .collect();
        if mine.is_empty() {
            return Ok(DevelopmentActivity::default());
        }

        let remotes = remote_facts(conn)?;
        let links: BTreeMap<RepositoryRef, ProjectId> = repository_links(conn)?
            .into_iter()
            .map(|(project, repository)| (repository, project))
            .collect();
        let projects: HashMap<EvidenceUid, ProjectId> = self
            .resolve_all_projects()?
            .into_iter()
            .filter_map(|(uid, resolution)| match resolution {
                ProjectResolution::Resolved(association) => Some((uid, association.project)),
                _ => None,
            })
            .collect();
        let locations = CommitLocations::read(conn)?;
        let usable = |repository: &RepositoryRef| match repository {
            RepositoryRef::Remote(key) => remotes.get(key).is_none_or(|facts| !facts.excluded),
            RepositoryRef::LocalOnly(_) => true,
        };

        let mut events = Vec::with_capacity(mine.len());
        let mut used = BTreeSet::new();
        for (date, revision) in mine {
            let uid = revision.item().uid();
            let project = projects.get(uid).copied();
            let repository = if revision.item().kind() == EvidenceKind::Commit {
                let seen = locations.of(conn, uid)?;
                let candidates: Vec<RepositoryRef> =
                    seen.repositories.into_iter().filter(usable).collect();
                if candidates.is_empty() && seen.any {
                    // Seen only in excluded clones or repositories.
                    continue;
                }
                candidates
                    .iter()
                    .find(|r| project.is_some() && links.get(*r) == project.as_ref())
                    .or(candidates.first())
                    .cloned()
            } else {
                match revision.repository() {
                    Some(repository) if !usable(repository) => continue,
                    other => other.cloned(),
                }
            };
            if let Some(repository) = &repository {
                used.insert(repository.clone());
            }
            events.push(ActivityEvent {
                date,
                revision,
                project,
                repository,
            });
        }
        let repositories = used
            .into_iter()
            .map(|repository| ActivityRepository {
                provider: match &repository {
                    RepositoryRef::Remote(key) => remotes.get(key).and_then(|f| f.provider),
                    RepositoryRef::LocalOnly(_) => None,
                },
                project: links.get(&repository).copied(),
                repository,
            })
            .collect();
        let change_requests = change_requests_of(conn, &events)?;
        Ok(DevelopmentActivity {
            events,
            repositories,
            change_requests,
        })
    }
}

/// The current revisions of the pull and merge requests the events refer to, by uid.
fn change_requests_of(
    conn: &Connection,
    events: &[ActivityEvent],
) -> Result<Vec<EvidenceRevision>, StoreError> {
    let referred: BTreeSet<&EvidenceUid> = events
        .iter()
        .filter_map(|e| match e.revision.attributes() {
            EvidenceAttributes::Review(a) => Some(&a.change_request),
            EvidenceAttributes::Approval(a) => Some(&a.change_request),
            EvidenceAttributes::ReviewComment(a) => Some(&a.change_request),
            EvidenceAttributes::ReviewRequest(a) => Some(&a.change_request),
            EvidenceAttributes::Commit(_) | EvidenceAttributes::ChangeRequest(_) => None,
        })
        .collect();
    let mut out = Vec::with_capacity(referred.len());
    for uid in referred {
        if let Some(stored) = current_evidence_in(conn, uid)?
            && matches!(
                stored.revision.attributes(),
                EvidenceAttributes::ChangeRequest(_)
            )
        {
            out.push(stored.revision);
        }
    }
    Ok(out)
}

/// Provider and exclusion of every stored remote repository.
fn remote_facts(
    conn: &Connection,
) -> Result<HashMap<RemoteRepositoryKey, RemoteFacts>, StoreError> {
    let mut stmt = conn
        .prepare("SELECT host, port, path, provider, excluded FROM remote_repositories")
        .map_err(map_err)?;
    let rows = stmt
        .query_map([], |row| {
            let provider = match row.get::<_, Option<String>>(3)? {
                Some(text) => Some(parse_text::<HostedProvider>(&text)?),
                None => None,
            };
            Ok((
                key_from_row(row, 0)?,
                RemoteFacts {
                    provider,
                    excluded: row.get(4)?,
                },
            ))
        })
        .map_err(map_err)?;
    rows.collect::<Result<_, _>>().map_err(map_err)
}

/// Where a commit was seen: the repositories of the clones it was seen in (their
/// remotes, or the clone itself when it has none) and the provider repositories that
/// listed it. Excluded clones give nothing; excluded repositories are filtered by the
/// caller.
struct CommitLocations {
    /// Clone row id → (excluded, repositories).
    clones: BTreeMap<i64, (bool, Vec<RepositoryRef>)>,
}

struct Seen {
    /// Whether it was seen anywhere, excluded places included.
    any: bool,
    /// Repositories of the places that are not excluded clones, ordered, once each.
    repositories: Vec<RepositoryRef>,
}

impl CommitLocations {
    fn read(conn: &Connection) -> Result<Self, StoreError> {
        let clones = clone_infos(conn)?
            .into_iter()
            .map(|(id, info)| (id, (info.excluded, info.repositories)))
            .collect();
        Ok(Self { clones })
    }

    fn of(&self, conn: &Connection, uid: &EvidenceUid) -> Result<Seen, StoreError> {
        let mut any = false;
        let mut repositories = BTreeSet::new();
        let mut sightings = conn
            .prepare_cached(
                "SELECT DISTINCT s.clone_id FROM clone_sightings s
                 JOIN evidence_items i ON i.id = s.evidence_id WHERE i.uid = ?1",
            )
            .map_err(map_err)?;
        let clone_ids = sightings
            .query_map([uid.as_str()], |row| row.get::<_, i64>(0))
            .map_err(map_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(map_err)?;
        for clone in clone_ids {
            any = true;
            if let Some((false, of_clone)) = self.clones.get(&clone) {
                repositories.extend(of_clone.iter().cloned());
            }
        }
        let mut hosted = conn
            .prepare_cached(
                "SELECT DISTINCT rr.host, rr.port, rr.path FROM evidence_observations o
                 JOIN evidence_items i ON i.id = o.evidence_id
                 JOIN remote_repositories rr ON rr.id = o.remote_repository_id
                 WHERE i.uid = ?1",
            )
            .map_err(map_err)?;
        let keys = hosted
            .query_map([uid.as_str()], |row| key_from_row(row, 0))
            .map_err(map_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(map_err)?;
        for key in keys {
            any = true;
            repositories.insert(RepositoryRef::Remote(key));
        }
        Ok(Seen {
            any,
            repositories: repositories.into_iter().collect(),
        })
    }
}
