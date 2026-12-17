//! Projects and how evidence maps to them (migrations 0002 and 0005; ADR-0008, ADR-0014).
//!
//! Everything here is **interpretation**: `projects`, `project_repositories`,
//! `project_aliases` and `evidence_project_overrides`. None of it is written into source
//! evidence, so changing a mapping changes how past evidence resolves when it is next
//! read, without adding, changing or duplicating a revision.
//!
//! - A project is something you create; nothing creates one for you.
//! - A repository (a remote repository, or a clone without remotes) belongs to at most
//!   one project. Forks are different repositories and are never linked for you.
//! - Resolution: a manual override wins, then repository links, then (commits only, when
//!   no repository is linked) folder aliases. Two or more projects stay ambiguous.
//! - Name aliases and project names only produce *suggestions* for unassigned
//!   repositories. Title keywords are stored for the window-context stage.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, Row, Transaction, params};
use worklog_core::StoreError;
use worklog_evidence::{
    AliasIndex, AliasKind, AliasMatch, CodebaseSuggestion, EvidenceKind, EvidenceUid, LocalClone,
    LocalCloneId, ProjectAlias, ProjectId, ProjectMap, ProjectResolution, RemoteRepositoryKey,
    RepositoryRef, folder_names,
};

use crate::connection::{map_err, write};
use crate::convert::{from_millis, parse_text, to_millis};
use crate::evidence::{
    clone_row, decode_revision, ensure_remote, find_remote, invalid, key_from_row,
};
use crate::store::SqliteStore;

/// Longest project name accepted, in characters.
pub const MAX_PROJECT_NAME_CHARS: usize = 100;
/// Longest project description accepted, in characters.
pub const MAX_PROJECT_DESCRIPTION_CHARS: usize = 2000;

/// Why a project change was refused. Every message can be shown as is.
#[derive(Debug, thiserror::Error)]
pub enum ProjectError {
    /// The name was empty or too long.
    #[error("enter a project name of at most 100 characters")]
    InvalidName,
    /// Another project already has this name (ignoring case).
    #[error("a project named \"{0}\" already exists")]
    NameTaken(String),
    /// The description was too long.
    #[error("a description can be at most 2000 characters")]
    DescriptionTooLong,
    /// The project does not exist (it may have been deleted meanwhile).
    #[error("the project no longer exists")]
    ProjectNotFound,
    /// Repositories cannot be added to an archived project.
    #[error("the project is archived; restore it first")]
    Archived,
    /// The repository already belongs to another project.
    #[error("this repository already belongs to project \"{project}\"; remove it there first")]
    RepositoryAssigned {
        /// The other project's name.
        project: String,
    },
    /// The local clone is not known (it may have been forgotten).
    #[error("that repository is no longer known; sync and try again")]
    RepositoryNotFound,
    /// A clone with remotes is mapped through its remote repositories.
    #[error("this clone has remotes; assign its remote repository instead")]
    CloneHasRemotes,
    /// The alias was not usable.
    #[error("{0}")]
    InvalidAlias(String),
    /// The project already has this alias.
    #[error("the project already has this alias")]
    DuplicateAlias,
    /// Worklog decisions use the project (ADR-0018): it is archived instead, so they
    /// keep pointing at it.
    #[error("{0} worklog entries use this project; archive it instead")]
    HasAllocations(usize),
    /// A storage failure.
    #[error(transparent)]
    Store(#[from] StoreError),
}

/// Row id of a `project_aliases` row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ProjectAliasId(pub i64);

/// A project as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredProject {
    /// Row id.
    pub id: ProjectId,
    /// Unique name (ignoring case).
    pub name: String,
    /// Optional notes.
    pub description: Option<String>,
    /// When it was created.
    pub created_at: DateTime<Utc>,
    /// When it was last changed.
    pub updated_at: DateTime<Utc>,
    /// When it was archived; `None` while active.
    pub archived_at: Option<DateTime<Utc>>,
}

impl StoredProject {
    /// Archived projects keep their mappings (history still resolves to them) but are
    /// not offered for new assignments or suggestions.
    #[must_use]
    pub fn is_archived(&self) -> bool {
        self.archived_at.is_some()
    }
}

/// One alias of a project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredProjectAlias {
    /// Row id.
    pub id: ProjectAliasId,
    /// The project.
    pub project: ProjectId,
    /// The alias.
    pub alias: ProjectAlias,
    /// When it was added.
    pub created_at: DateTime<Utc>,
}

/// What deleting a project removed. Evidence is never deleted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProjectDeletion {
    /// Repository links removed (the repositories become unassigned).
    pub repositories: usize,
    /// Aliases removed.
    pub aliases: usize,
    /// Manual assignments removed (those items resolve normally again).
    pub overrides: usize,
}

/// A local clone of a known repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownClone {
    /// Clone id.
    pub id: LocalCloneId,
    /// Worktree path.
    pub path: String,
    /// Excluded clones are never collected.
    pub excluded: bool,
}

/// A repository that can be assigned to a project, with what is known about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownRepository {
    /// The repository.
    pub repository: RepositoryRef,
    /// Its project, if assigned.
    pub project: Option<ProjectId>,
    /// An excluded remote repository (never collected).
    pub excluded: bool,
    /// Local clones that have it as a remote (or the clone itself, if local-only).
    pub clones: Vec<KnownClone>,
    /// Commits of yours seen in those clones.
    pub commits: u64,
    /// Other repositories whose clones share root commits with this one's: possibly a
    /// fork or a copy. Shown only; never linked for you.
    pub shares_history_with: Vec<RepositoryRef>,
    /// For an unassigned repository: the active project whose name, name alias or folder
    /// alias matches it, or all of them when several do. Never applied for you, and
    /// never offered when the repository shares history with an assigned repository.
    pub suggestion: AliasMatch,
}

/// A mapping that makes evidence ambiguous.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MappingConflict {
    /// A clone's remotes belong to different projects, so commits seen only in it are
    /// ambiguous (typically a fork and its original assigned to different projects).
    CloneInSeveralProjects {
        /// The clone.
        clone: LocalCloneId,
        /// Its worktree path.
        path: String,
        /// The projects its remotes belong to.
        projects: BTreeSet<ProjectId>,
    },
    /// The same alias belongs to several projects, so it never decides between them.
    SharedAlias {
        /// What it matches.
        kind: AliasKind,
        /// The alias as first entered.
        value: String,
        /// The projects that have it.
        projects: BTreeSet<ProjectId>,
    },
}

/// How current evidence resolves, counted.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectEvidenceCounts {
    /// Items resolved to each project.
    pub by_project: BTreeMap<ProjectId, u64>,
    /// Items that matched several projects.
    pub ambiguous: u64,
    /// Items that matched no project.
    pub unresolved: u64,
}

/// [`SqliteStore::projects`] on `conn`, without a transaction of its own.
pub(crate) fn projects_in(conn: &Connection) -> Result<Vec<StoredProject>, StoreError> {
    let mut stmt = conn
        .prepare(&format!(
            "SELECT {PROJECT_COLUMNS} FROM projects ORDER BY name COLLATE NOCASE, id"
        ))
        .map_err(map_err)?;
    let rows = stmt.query_map([], project_from_row).map_err(map_err)?;
    rows.collect::<Result<_, _>>().map_err(map_err)
}

fn project_from_row(row: &Row<'_>) -> rusqlite::Result<StoredProject> {
    Ok(StoredProject {
        id: ProjectId(row.get(0)?),
        name: row.get(1)?,
        description: row.get(2)?,
        created_at: from_millis(row.get(3)?)?,
        updated_at: from_millis(row.get(4)?)?,
        archived_at: row.get::<_, Option<i64>>(5)?.map(from_millis).transpose()?,
    })
}

const PROJECT_COLUMNS: &str = "id, name, description, created_at, updated_at, archived_at";

fn find_project(conn: &Connection, id: ProjectId) -> Result<Option<StoredProject>, StoreError> {
    conn.query_row(
        &format!("SELECT {PROJECT_COLUMNS} FROM projects WHERE id = ?1"),
        [id.0],
        project_from_row,
    )
    .optional()
    .map_err(map_err)
}

fn require_project(conn: &Connection, id: ProjectId) -> Result<StoredProject, ProjectError> {
    find_project(conn, id)?.ok_or(ProjectError::ProjectNotFound)
}

fn project_name(name: &str) -> Result<String, ProjectError> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > MAX_PROJECT_NAME_CHARS {
        return Err(ProjectError::InvalidName);
    }
    Ok(name.to_owned())
}

/// Names are unique ignoring case, including non-ASCII letters (SQLite's `NOCASE` only
/// folds ASCII).
fn check_name_free(
    conn: &Connection,
    name: &str,
    except: Option<ProjectId>,
) -> Result<(), ProjectError> {
    let wanted = name.to_lowercase();
    let mut stmt = conn
        .prepare("SELECT id, name FROM projects")
        .map_err(map_err)?;
    let rows = stmt
        .query_map([], |row| {
            Ok((ProjectId(row.get(0)?), row.get::<_, String>(1)?))
        })
        .map_err(map_err)?;
    for row in rows {
        let (id, existing) = row.map_err(map_err)?;
        if Some(id) != except && existing.to_lowercase() == wanted {
            return Err(ProjectError::NameTaken(existing));
        }
    }
    Ok(())
}

fn description(text: Option<&str>) -> Result<Option<String>, ProjectError> {
    let Some(text) = text.map(str::trim).filter(|t| !t.is_empty()) else {
        return Ok(None);
    };
    if text.chars().count() > MAX_PROJECT_DESCRIPTION_CHARS {
        return Err(ProjectError::DescriptionTooLong);
    }
    Ok(Some(text.to_owned()))
}

/// Runs `op` in a write transaction. `op` must make its checks before writing: an inner
/// [`ProjectError`] still commits whatever was written before it.
fn project_write<T>(
    store: &mut SqliteStore,
    mut op: impl FnMut(&Transaction<'_>) -> Result<T, ProjectError>,
) -> Result<T, ProjectError> {
    let options = store.options;
    write(&mut store.conn, options, |tx| match op(tx) {
        Ok(value) => Ok(Ok(value)),
        Err(ProjectError::Store(err)) => Err(err),
        Err(other) => Ok(Err(other)),
    })?
}

/// The project a repository is linked to, if any.
fn linked_project(
    conn: &Connection,
    repository: &RepositoryRef,
) -> Result<Option<ProjectId>, StoreError> {
    let (sql, id) = match repository {
        RepositoryRef::Remote(key) => match find_remote(conn, key)? {
            Some((id, _)) => (
                "SELECT project_id FROM project_repositories WHERE remote_repository_id = ?1",
                id,
            ),
            None => return Ok(None),
        },
        RepositoryRef::LocalOnly(clone) => match clone_row(conn, clone)? {
            Some((id, _)) => (
                "SELECT project_id FROM project_repositories WHERE local_clone_id = ?1",
                id,
            ),
            None => return Ok(None),
        },
    };
    conn.query_row(sql, [id], |row| row.get(0))
        .optional()
        .map_err(map_err)
        .map(|found| found.map(ProjectId))
}

fn local_clone_id(text: &str) -> rusqlite::Result<LocalCloneId> {
    LocalCloneId::from_worktree_path(text).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(
            0,
            rusqlite::types::Type::Text,
            Box::new(invalid(err.to_string())),
        )
    })
}

/// A local clone row with the repositories it stands for.
pub(crate) struct CloneInfo {
    id: LocalCloneId,
    path: String,
    pub(crate) excluded: bool,
    pub(crate) repositories: Vec<RepositoryRef>,
}

/// Every local clone by row id, with its repositories (its remotes, or itself when it
/// has none).
pub(crate) fn clone_infos(conn: &Connection) -> Result<BTreeMap<i64, CloneInfo>, StoreError> {
    let mut clones = BTreeMap::new();
    {
        let mut stmt = conn
            .prepare("SELECT id, worktree_key, worktree_path, excluded FROM local_clones")
            .map_err(map_err)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    CloneInfo {
                        id: local_clone_id(&row.get::<_, String>(1)?)?,
                        path: row.get(2)?,
                        excluded: row.get(3)?,
                        repositories: Vec::new(),
                    },
                ))
            })
            .map_err(map_err)?;
        for row in rows {
            let (row_id, info) = row.map_err(map_err)?;
            clones.insert(row_id, info);
        }
    }
    let mut stmt = conn
        .prepare(
            "SELECT DISTINCT cr.clone_id, r.host, r.port, r.path FROM clone_remotes cr
             JOIN remote_repositories r ON r.id = cr.remote_repository_id
             ORDER BY r.host, r.port, r.path",
        )
        .map_err(map_err)?;
    let rows = stmt
        .query_map([], |row| Ok((row.get::<_, i64>(0)?, key_from_row(row, 1)?)))
        .map_err(map_err)?;
    for row in rows {
        let (clone, key) = row.map_err(map_err)?;
        if let Some(info) = clones.get_mut(&clone) {
            info.repositories.push(RepositoryRef::Remote(key));
        }
    }
    for info in clones.values_mut() {
        if info.repositories.is_empty() {
            info.repositories
                .push(RepositoryRef::LocalOnly(info.id.clone()));
        }
    }
    Ok(clones)
}

/// Every repository link.
pub(crate) fn repository_links(
    conn: &Connection,
) -> Result<Vec<(ProjectId, RepositoryRef)>, StoreError> {
    let mut stmt = conn
        .prepare(
            "SELECT pr.project_id, r.host, r.port, r.path, c.worktree_key
             FROM project_repositories pr
             LEFT JOIN remote_repositories r ON r.id = pr.remote_repository_id
             LEFT JOIN local_clones c ON c.id = pr.local_clone_id
             ORDER BY pr.id",
        )
        .map_err(map_err)?;
    let rows = stmt
        .query_map([], |row| {
            let project = ProjectId(row.get(0)?);
            let repository = match row.get::<_, Option<String>>(1)? {
                Some(_) => RepositoryRef::Remote(key_from_row(row, 1)?),
                None => RepositoryRef::LocalOnly(local_clone_id(&row.get::<_, String>(4)?)?),
            };
            Ok((project, repository))
        })
        .map_err(map_err)?;
    rows.collect::<Result<_, _>>().map_err(map_err)
}

pub(crate) fn aliases(conn: &Connection) -> Result<Vec<StoredProjectAlias>, StoreError> {
    let mut stmt = conn
        .prepare(
            "SELECT id, project_id, kind, value, created_at FROM project_aliases
             ORDER BY project_id, kind, match_key",
        )
        .map_err(map_err)?;
    let rows = stmt
        .query_map([], |row| {
            let kind: AliasKind = parse_text(&row.get::<_, String>(2)?)?;
            let value: String = row.get(3)?;
            let alias = ProjectAlias::new(kind, &value).map_err(|err| {
                rusqlite::Error::FromSqlConversionFailure(
                    3,
                    rusqlite::types::Type::Text,
                    Box::new(invalid(err.to_string())),
                )
            })?;
            Ok(StoredProjectAlias {
                id: ProjectAliasId(row.get(0)?),
                project: ProjectId(row.get(1)?),
                alias,
                created_at: from_millis(row.get(4)?)?,
            })
        })
        .map_err(map_err)?;
    rows.collect::<Result<_, _>>().map_err(map_err)
}

/// The last path segment of a repository, used for name suggestions.
fn repository_name(repository: &RepositoryRef) -> String {
    match repository {
        RepositoryRef::Remote(key) => key.path().rsplit('/').next().unwrap_or("").to_owned(),
        RepositoryRef::LocalOnly(clone) => folder_names(clone.as_str()).pop().unwrap_or_default(),
    }
}

/// Combines alias matches: one project only if every match names the same project.
fn merge(matches: impl IntoIterator<Item = AliasMatch>) -> AliasMatch {
    let mut first: Option<(ProjectId, String)> = None;
    let mut all = BTreeSet::new();
    for found in matches {
        match found {
            AliasMatch::None => {}
            AliasMatch::One { project, alias } => {
                all.insert(project);
                first.get_or_insert((project, alias));
            }
            AliasMatch::Ambiguous(projects) => all.extend(projects),
        }
    }
    match (all.len(), first) {
        (0, _) => AliasMatch::None,
        (1, Some((project, alias))) => AliasMatch::One { project, alias },
        _ => AliasMatch::Ambiguous(all),
    }
}

impl SqliteStore {
    // ----- projects -------------------------------------------------------------------

    /// Creates a project. Names are unique, ignoring case.
    ///
    /// # Errors
    /// [`ProjectError::InvalidName`], [`ProjectError::NameTaken`], or a storage failure.
    pub fn create_project(
        &mut self,
        name: &str,
        at: DateTime<Utc>,
    ) -> Result<ProjectId, ProjectError> {
        self.create_project_with(name, None, at)
    }

    /// Creates a project with an optional description.
    ///
    /// # Errors
    /// As [`SqliteStore::create_project`], plus [`ProjectError::DescriptionTooLong`].
    pub fn create_project_with(
        &mut self,
        name: &str,
        notes: Option<&str>,
        at: DateTime<Utc>,
    ) -> Result<ProjectId, ProjectError> {
        let name = project_name(name)?;
        let notes = description(notes)?;
        project_write(self, |tx| {
            check_name_free(tx, &name, None)?;
            tx.execute(
                "INSERT INTO projects (name, description, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?3)",
                params![name, notes, to_millis(at)],
            )
            .map_err(map_err)?;
            Ok(ProjectId(tx.last_insert_rowid()))
        })
    }

    /// Every project, active and archived, by name.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure or invalid stored data.
    pub fn projects(&self) -> Result<Vec<StoredProject>, StoreError> {
        projects_in(&self.conn)
    }

    /// One project.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure or invalid stored data.
    pub fn project(&self, id: ProjectId) -> Result<Option<StoredProject>, StoreError> {
        find_project(&self.conn, id)
    }

    /// Renames a project and replaces its description (`None` or blank clears it).
    ///
    /// # Errors
    /// [`ProjectError::ProjectNotFound`], the name and description errors of
    /// [`SqliteStore::create_project_with`], or a storage failure.
    pub fn update_project(
        &mut self,
        id: ProjectId,
        name: &str,
        notes: Option<&str>,
        at: DateTime<Utc>,
    ) -> Result<(), ProjectError> {
        let name = project_name(name)?;
        let notes = description(notes)?;
        project_write(self, |tx| {
            require_project(tx, id)?;
            check_name_free(tx, &name, Some(id))?;
            tx.execute(
                "UPDATE projects SET name = ?2, description = ?3, updated_at = ?4 WHERE id = ?1",
                params![id.0, name, notes, to_millis(at)],
            )
            .map_err(map_err)?;
            Ok(())
        })
    }

    /// Archives (`true`) or restores (`false`) a project. Its links, aliases and manual
    /// assignments are kept, so past evidence still resolves to it.
    ///
    /// # Errors
    /// [`ProjectError::ProjectNotFound`] or a storage failure.
    pub fn set_project_archived(
        &mut self,
        id: ProjectId,
        archived: bool,
        at: DateTime<Utc>,
    ) -> Result<(), ProjectError> {
        project_write(self, |tx| {
            let project = require_project(tx, id)?;
            if project.is_archived() == archived {
                return Ok(());
            }
            tx.execute(
                "UPDATE projects SET archived_at = ?2, updated_at = ?3 WHERE id = ?1",
                params![id.0, archived.then(|| to_millis(at)), to_millis(at)],
            )
            .map_err(map_err)?;
            Ok(())
        })
    }

    /// Deletes a project with its repository links, aliases and manual assignments.
    /// Evidence, its revisions and provenance are untouched: the items resolve without
    /// the project from then on. A project any worklog decision uses (any status) is
    /// never deleted: archive it instead.
    ///
    /// # Errors
    /// [`ProjectError::ProjectNotFound`], [`ProjectError::HasAllocations`] or a storage
    /// failure.
    pub fn delete_project(&mut self, id: ProjectId) -> Result<ProjectDeletion, ProjectError> {
        project_write(self, |tx| {
            require_project(tx, id)?;
            let count = |table: &str| -> Result<usize, StoreError> {
                let rows: i64 = tx
                    .query_row(
                        &format!("SELECT count(*) FROM {table} WHERE project_id = ?1"),
                        [id.0],
                        |row| row.get(0),
                    )
                    .map_err(map_err)?;
                usize::try_from(rows).map_err(|_| invalid("negative count"))
            };
            let allocations = count("allocations")?;
            if allocations > 0 {
                return Err(ProjectError::HasAllocations(allocations));
            }
            let deletion = ProjectDeletion {
                repositories: count("project_repositories")?,
                aliases: count("project_aliases")?,
                overrides: count("evidence_project_overrides")?,
            };
            tx.execute("DELETE FROM projects WHERE id = ?1", [id.0])
                .map_err(map_err)?;
            Ok(deletion)
        })
    }

    // ----- repository links -----------------------------------------------------------

    /// Assigns a repository to a project: a remote repository (every clone of it, and
    /// pull or merge requests targeting it), or a clone without remotes. A repository
    /// belongs to at most one project; assigning it again to the same project does
    /// nothing. A remote repository not seen yet is recorded so it can be assigned
    /// before its first sync.
    ///
    /// # Errors
    /// [`ProjectError::ProjectNotFound`], [`ProjectError::Archived`],
    /// [`ProjectError::RepositoryAssigned`], [`ProjectError::RepositoryNotFound`] or
    /// [`ProjectError::CloneHasRemotes`] for a local clone, or a storage failure.
    pub fn link_project_repository(
        &mut self,
        project: ProjectId,
        repository: &RepositoryRef,
        at: DateTime<Utc>,
    ) -> Result<(), ProjectError> {
        project_write(self, |tx| {
            if require_project(tx, project)?.is_archived() {
                return Err(ProjectError::Archived);
            }
            match linked_project(tx, repository)? {
                Some(current) if current == project => return Ok(()),
                Some(other) => {
                    return Err(ProjectError::RepositoryAssigned {
                        project: require_project(tx, other)?.name,
                    });
                }
                None => {}
            }
            match repository {
                RepositoryRef::Remote(key) => {
                    let (repo_id, _) = ensure_remote(tx, key, at)?;
                    tx.execute(
                        "INSERT INTO project_repositories (project_id, remote_repository_id)
                         VALUES (?1, ?2)",
                        params![project.0, repo_id],
                    )
                    .map_err(map_err)?;
                }
                RepositoryRef::LocalOnly(clone) => {
                    let (clone_id, _) =
                        clone_row(tx, clone)?.ok_or(ProjectError::RepositoryNotFound)?;
                    let remotes: i64 = tx
                        .query_row(
                            "SELECT count(*) FROM clone_remotes WHERE clone_id = ?1",
                            [clone_id],
                            |row| row.get(0),
                        )
                        .map_err(map_err)?;
                    if remotes > 0 {
                        return Err(ProjectError::CloneHasRemotes);
                    }
                    tx.execute(
                        "INSERT INTO project_repositories (project_id, local_clone_id)
                         VALUES (?1, ?2)",
                        params![project.0, clone_id],
                    )
                    .map_err(map_err)?;
                }
            }
            Ok(())
        })
    }

    /// Removes a repository from a project; it becomes unassigned. Nothing else changes.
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

    /// Every repository link, oldest first.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure or invalid stored data.
    pub fn project_repository_links(&self) -> Result<Vec<(ProjectId, RepositoryRef)>, StoreError> {
        repository_links(&self.conn)
    }

    /// The project a repository is assigned to.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure.
    pub fn repository_project(
        &self,
        repository: &RepositoryRef,
    ) -> Result<Option<ProjectId>, StoreError> {
        linked_project(&self.conn, repository)
    }

    // ----- aliases --------------------------------------------------------------------

    /// Adds an alias to a project. The same alias on two projects is allowed; it then
    /// never decides between them.
    ///
    /// # Errors
    /// [`ProjectError::ProjectNotFound`], [`ProjectError::DuplicateAlias`], or a storage
    /// failure.
    pub fn add_project_alias(
        &mut self,
        project: ProjectId,
        alias: &ProjectAlias,
        at: DateTime<Utc>,
    ) -> Result<ProjectAliasId, ProjectError> {
        project_write(self, |tx| {
            require_project(tx, project)?;
            let exists: bool = tx
                .query_row(
                    "SELECT EXISTS (SELECT 1 FROM project_aliases
                     WHERE project_id = ?1 AND kind = ?2 AND match_key = ?3)",
                    params![project.0, alias.kind().as_str(), alias.key()],
                    |row| row.get(0),
                )
                .map_err(map_err)?;
            if exists {
                return Err(ProjectError::DuplicateAlias);
            }
            tx.execute(
                "INSERT INTO project_aliases (project_id, kind, value, match_key, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    project.0,
                    alias.kind().as_str(),
                    alias.value(),
                    alias.key(),
                    to_millis(at)
                ],
            )
            .map_err(map_err)?;
            Ok(ProjectAliasId(tx.last_insert_rowid()))
        })
    }

    /// Removes an alias.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure.
    pub fn remove_project_alias(&mut self, id: ProjectAliasId) -> Result<(), StoreError> {
        write(&mut self.conn, self.options, |tx| {
            tx.execute("DELETE FROM project_aliases WHERE id = ?1", [id.0])
                .map_err(map_err)?;
            Ok(())
        })
    }

    /// Every alias, grouped by project.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure or invalid stored data.
    pub fn project_aliases(&self) -> Result<Vec<StoredProjectAlias>, StoreError> {
        aliases(&self.conn)
    }

    /// Matches window-title keywords of active projects (the same index window context
    /// resolution uses, ADR-0017).
    ///
    /// # Errors
    /// [`StoreError`] on backend failure or invalid stored data.
    pub fn match_title_keywords(&self, title: &str) -> Result<AliasMatch, StoreError> {
        Ok(self.active_alias_index(false)?.match_title(title))
    }

    /// Aliases of active projects; with `names`, each project's own name as a name alias.
    pub(crate) fn active_alias_index(&self, names: bool) -> Result<AliasIndex, StoreError> {
        let active: BTreeMap<ProjectId, StoredProject> = self
            .projects()?
            .into_iter()
            .filter(|p| !p.is_archived())
            .map(|p| (p.id, p))
            .collect();
        let mut index = AliasIndex::default();
        if names {
            for project in active.values() {
                if let Ok(alias) = ProjectAlias::new(AliasKind::Name, &project.name) {
                    index.add(project.id, alias);
                }
            }
        }
        for stored in aliases(&self.conn)? {
            if active.contains_key(&stored.project) {
                index.add(stored.project, stored.alias);
            }
        }
        Ok(index)
    }

    // ----- manual overrides -----------------------------------------------------------

    /// Assigns one evidence item to a project by hand. Wins over everything else.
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

    // ----- resolution -----------------------------------------------------------------

    /// Resolves an item's project when read (module docs give the order). For a commit,
    /// the repositories and folders are those of the non-excluded clones it was seen in,
    /// plus repositories a provider saw it in. `None` for an unknown item.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure or invalid stored data.
    pub fn resolve_project(
        &self,
        uid: &EvidenceUid,
    ) -> Result<Option<ProjectResolution>, StoreError> {
        Ok(self
            .resolve_projects_where(Some(uid))?
            .into_iter()
            .next()
            .map(|(_, resolution)| resolution))
    }

    /// Resolves every current evidence item, by uid.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure or invalid stored data.
    pub fn resolve_all_projects(
        &self,
    ) -> Result<Vec<(EvidenceUid, ProjectResolution)>, StoreError> {
        self.resolve_projects_where(None)
    }

    /// How current evidence resolves, counted per project.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure or invalid stored data.
    pub fn project_evidence_counts(&self) -> Result<ProjectEvidenceCounts, StoreError> {
        let mut counts = ProjectEvidenceCounts::default();
        for (_, resolution) in self.resolve_all_projects()? {
            match resolution {
                ProjectResolution::Resolved(association) => {
                    *counts.by_project.entry(association.project).or_default() += 1;
                }
                ProjectResolution::Ambiguous(_) => counts.ambiguous += 1,
                ProjectResolution::Unresolved => counts.unresolved += 1,
            }
        }
        Ok(counts)
    }

    fn resolve_projects_where(
        &self,
        only: Option<&EvidenceUid>,
    ) -> Result<Vec<(EvidenceUid, ProjectResolution)>, StoreError> {
        let conn = &self.conn;
        let only = only.map(EvidenceUid::as_str);
        let mut map = ProjectMap::default();
        for (project, repository) in repository_links(conn)? {
            map.link_repository(project, repository);
        }
        for stored in aliases(conn)? {
            map.add_alias(stored.project, stored.alias);
        }
        // Item id → manual assignment.
        let mut overrides: HashMap<i64, ProjectId> = HashMap::new();
        {
            let mut stmt = conn
                .prepare(
                    "SELECT o.evidence_id, o.project_id FROM evidence_project_overrides o
                     JOIN evidence_items i ON i.id = o.evidence_id
                     WHERE ?1 IS NULL OR i.uid = ?1",
                )
                .map_err(map_err)?;
            let rows = stmt
                .query_map([only], |row| {
                    Ok((row.get::<_, i64>(0)?, ProjectId(row.get(1)?)))
                })
                .map_err(map_err)?;
            for row in rows {
                let (item, project) = row.map_err(map_err)?;
                overrides.insert(item, project);
            }
        }

        let clones = clone_infos(conn)?;
        // Commit item id → clones it was seen in.
        let mut sightings: HashMap<i64, Vec<i64>> = HashMap::new();
        {
            let mut stmt = conn
                .prepare(
                    "SELECT DISTINCT s.evidence_id, s.clone_id FROM clone_sightings s
                     JOIN evidence_items i ON i.id = s.evidence_id
                     WHERE ?1 IS NULL OR i.uid = ?1",
                )
                .map_err(map_err)?;
            let rows = stmt
                .query_map([only], |row| {
                    Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
                })
                .map_err(map_err)?;
            for row in rows {
                let (item, clone) = row.map_err(map_err)?;
                sightings.entry(item).or_default().push(clone);
            }
        }
        // Item id → repositories a provider saw it in.
        let mut hosted: HashMap<i64, Vec<RemoteRepositoryKey>> = HashMap::new();
        {
            let mut stmt = conn
                .prepare(
                    "SELECT DISTINCT o.evidence_id, rr.host, rr.port, rr.path
                     FROM evidence_observations o
                     JOIN evidence_items i ON i.id = o.evidence_id
                     JOIN remote_repositories rr ON rr.id = o.remote_repository_id
                     WHERE rr.excluded = 0 AND (?1 IS NULL OR i.uid = ?1)",
                )
                .map_err(map_err)?;
            let rows = stmt
                .query_map([only], |row| {
                    Ok((row.get::<_, i64>(0)?, key_from_row(row, 1)?))
                })
                .map_err(map_err)?;
            for row in rows {
                let (item, key) = row.map_err(map_err)?;
                hosted.entry(item).or_default().push(key);
            }
        }

        let mut stmt = conn
            .prepare(
                "SELECT i.id, r.data FROM evidence_items i
                 JOIN evidence_state s ON s.evidence_id = i.id
                 JOIN evidence_revisions r ON r.id = s.current_revision_id
                 WHERE ?1 IS NULL OR i.uid = ?1
                 ORDER BY i.id",
            )
            .map_err(map_err)?;
        let rows = stmt
            .query_map([only], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    decode_revision(&row.get::<_, String>(1)?)?,
                ))
            })
            .map_err(map_err)?;
        let mut resolved = Vec::new();
        for row in rows {
            let (item, revision) = row.map_err(map_err)?;
            let mut repositories = Vec::new();
            let mut folders = Vec::new();
            if revision.item().kind() == EvidenceKind::Commit {
                for clone in sightings.get(&item).into_iter().flatten() {
                    if let Some(info) = clones.get(clone).filter(|info| !info.excluded) {
                        repositories.extend(info.repositories.iter().cloned());
                        folders.push(info.path.clone());
                    }
                }
                for key in hosted.get(&item).into_iter().flatten() {
                    repositories.push(RepositoryRef::Remote(key.clone()));
                }
            }
            if let Some(project) = overrides.get(&item) {
                map.set_override(revision.item().uid().clone(), *project);
            }
            let resolution = map.resolve_with_folders(&revision, &repositories, &folders);
            resolved.push((revision.item().uid().clone(), resolution));
        }
        Ok(resolved)
    }

    // ----- overview -------------------------------------------------------------------

    /// Every repository that can be assigned: each remote repository, and each clone
    /// without remotes, with its project, clones, commit count, related repositories and
    /// (when unassigned) a suggested project.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure or invalid stored data.
    pub fn known_repositories(&self) -> Result<Vec<KnownRepository>, StoreError> {
        let conn = &self.conn;
        let clones = clone_infos(conn)?;
        let links: BTreeMap<RepositoryRef, ProjectId> = repository_links(conn)?
            .into_iter()
            .map(|(project, repository)| (repository, project))
            .collect();

        let mut repositories: BTreeMap<RepositoryRef, KnownRepository> = BTreeMap::new();
        {
            let mut stmt = conn
                .prepare("SELECT host, port, path, excluded FROM remote_repositories")
                .map_err(map_err)?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((key_from_row(row, 0)?, row.get::<_, bool>(3)?))
                })
                .map_err(map_err)?;
            for row in rows {
                let (key, excluded) = row.map_err(map_err)?;
                let repository = RepositoryRef::Remote(key);
                repositories.insert(
                    repository.clone(),
                    KnownRepository {
                        project: links.get(&repository).copied(),
                        repository,
                        excluded,
                        clones: Vec::new(),
                        commits: 0,
                        shares_history_with: Vec::new(),
                        suggestion: AliasMatch::None,
                    },
                );
            }
        }
        for info in clones.values() {
            for repository in &info.repositories {
                let entry =
                    repositories
                        .entry(repository.clone())
                        .or_insert_with(|| KnownRepository {
                            project: links.get(repository).copied(),
                            repository: repository.clone(),
                            excluded: info.excluded,
                            clones: Vec::new(),
                            commits: 0,
                            shares_history_with: Vec::new(),
                            suggestion: AliasMatch::None,
                        });
                entry.clones.push(KnownClone {
                    id: info.id.clone(),
                    path: info.path.clone(),
                    excluded: info.excluded,
                });
            }
        }

        // Your commits seen in each repository's clones, counted once per repository.
        let mut commits: BTreeMap<RepositoryRef, BTreeSet<i64>> = BTreeMap::new();
        {
            let mut stmt = conn
                .prepare("SELECT DISTINCT evidence_id, clone_id FROM clone_sightings")
                .map_err(map_err)?;
            let rows = stmt
                .query_map([], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)))
                .map_err(map_err)?;
            for row in rows {
                let (item, clone) = row.map_err(map_err)?;
                for repository in clones
                    .get(&clone)
                    .map(|c| &c.repositories)
                    .into_iter()
                    .flatten()
                {
                    commits.entry(repository.clone()).or_default().insert(item);
                }
            }
        }
        for (repository, items) in commits {
            if let Some(entry) = repositories.get_mut(&repository) {
                entry.commits = items.len() as u64;
            }
        }

        // Shared root commits between clones of different repositories.
        let mut full: Vec<(LocalClone, Vec<RepositoryRef>)> = Vec::new();
        for info in clones.values() {
            if let Some(stored) = self.local_clone(&info.id)? {
                full.push((stored.clone, info.repositories.clone()));
            }
        }
        let mut related: BTreeMap<RepositoryRef, BTreeSet<RepositoryRef>> = BTreeMap::new();
        for (i, (a, a_repos)) in full.iter().enumerate() {
            for (b, b_repos) in &full[i + 1..] {
                if CodebaseSuggestion::between(a, b).is_none() {
                    continue;
                }
                for x in a_repos {
                    for y in b_repos {
                        if x != y {
                            related.entry(x.clone()).or_default().insert(y.clone());
                            related.entry(y.clone()).or_default().insert(x.clone());
                        }
                    }
                }
            }
        }
        for (repository, others) in related {
            if let Some(entry) = repositories.get_mut(&repository) {
                entry.shares_history_with = others.into_iter().collect();
            }
        }

        // Suggestions for unassigned repositories (never applied). A repository that
        // shares history with an assigned one gets none: a fork usually has the same
        // name as its original, and a name match must not invite merging them.
        let index = self.active_alias_index(true)?;
        for entry in repositories.values_mut() {
            if entry.project.is_some()
                || entry.excluded
                || entry
                    .shares_history_with
                    .iter()
                    .any(|other| links.contains_key(other))
            {
                continue;
            }
            let mut matches = vec![index.match_name(&repository_name(&entry.repository))];
            for clone in &entry.clones {
                if let Some(leaf) = folder_names(&clone.path).pop() {
                    matches.push(index.match_name(&leaf));
                }
            }
            let paths: Vec<String> = entry.clones.iter().map(|c| c.path.clone()).collect();
            matches.push(index.match_folders(&paths));
            entry.suggestion = merge(matches);
        }
        Ok(repositories.into_values().collect())
    }

    /// Mappings that make evidence ambiguous, for you to resolve.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure or invalid stored data.
    pub fn project_mapping_conflicts(&self) -> Result<Vec<MappingConflict>, StoreError> {
        let conn = &self.conn;
        let links: BTreeMap<RepositoryRef, ProjectId> = repository_links(conn)?
            .into_iter()
            .map(|(project, repository)| (repository, project))
            .collect();
        let mut conflicts = Vec::new();
        for info in clone_infos(conn)?.into_values() {
            if info.excluded {
                continue;
            }
            let projects: BTreeSet<ProjectId> = info
                .repositories
                .iter()
                .filter_map(|repository| links.get(repository).copied())
                .collect();
            if projects.len() > 1 {
                conflicts.push(MappingConflict::CloneInSeveralProjects {
                    clone: info.id,
                    path: info.path,
                    projects,
                });
            }
        }
        let mut shared: BTreeMap<(AliasKind, String), (String, BTreeSet<ProjectId>)> =
            BTreeMap::new();
        for stored in aliases(conn)? {
            let entry = shared
                .entry((stored.alias.kind(), stored.alias.key().to_owned()))
                .or_insert_with(|| (stored.alias.value().to_owned(), BTreeSet::new()));
            entry.1.insert(stored.project);
        }
        for ((kind, _), (value, projects)) in shared {
            if projects.len() > 1 {
                conflicts.push(MappingConflict::SharedAlias {
                    kind,
                    value,
                    projects,
                });
            }
        }
        Ok(conflicts)
    }
}
