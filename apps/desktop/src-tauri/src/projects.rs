//! Project management commands (ADR-0014): projects, repository assignments and aliases.
//! Minimal by design. Projects are interpretation only: nothing here changes collected
//! evidence, and nothing is assigned without you choosing it.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tauri::State;
use worklog_evidence::{
    AliasKind, AliasMatch, LocalCloneId, ProjectAlias, ProjectId, RemoteRepositoryKey,
    RepositoryRef,
};
use worklog_storage::{
    KnownRepository, MappingConflict, ProjectError, SqliteStore, StoredProject, StoredProjectAlias,
};

use crate::commands::{blocking, open};
use crate::error::CommandError;
use crate::state::AppState;

impl From<ProjectError> for CommandError {
    fn from(err: ProjectError) -> Self {
        match err {
            ProjectError::Store(store) => store.into(),
            other => Self::InvalidInput(other.to_string()),
        }
    }
}

/// A repository as the UI names it, and sends it back.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum RepositoryKeyView {
    /// A remote repository.
    Remote {
        host: String,
        port: Option<u16>,
        path: String,
    },
    /// A clone without remotes.
    LocalOnly { clone_id: String },
}

impl From<&RepositoryRef> for RepositoryKeyView {
    fn from(repository: &RepositoryRef) -> Self {
        match repository {
            RepositoryRef::Remote(key) => Self::Remote {
                host: key.host().to_owned(),
                port: key.port(),
                path: key.path().to_owned(),
            },
            RepositoryRef::LocalOnly(clone) => Self::LocalOnly {
                clone_id: clone.as_str().to_owned(),
            },
        }
    }
}

impl TryFrom<RepositoryKeyView> for RepositoryRef {
    type Error = CommandError;

    /// Re-validates what the UI sent; it is never trusted as a stored key.
    fn try_from(view: RepositoryKeyView) -> Result<Self, CommandError> {
        let unknown = || CommandError::InvalidInput("unknown repository".to_owned());
        match view {
            RepositoryKeyView::Remote { host, port, path } => {
                RemoteRepositoryKey::from_parts(&host, port, &path)
                    .map(RepositoryRef::Remote)
                    .map_err(|_| unknown())
            }
            RepositoryKeyView::LocalOnly { clone_id } => {
                LocalCloneId::from_worktree_path(&clone_id)
                    .map(RepositoryRef::LocalOnly)
                    .map_err(|_| unknown())
            }
        }
    }
}

pub(crate) fn repository_label(repository: &RepositoryRef) -> String {
    match repository {
        RepositoryRef::Remote(key) => key.to_string(),
        RepositoryRef::LocalOnly(clone) => clone.as_str().to_owned(),
    }
}

/// `github`, `gitlab`, `remote` (another Git server) or `local` (no remote). For display.
fn repository_host_kind(repository: &RepositoryRef) -> &'static str {
    match repository {
        RepositoryRef::Remote(key) if key.host() == "github.com" => "github",
        RepositoryRef::Remote(key)
            if key.host() == "gitlab.com" || key.host().starts_with("gitlab.") =>
        {
            "gitlab"
        }
        RepositoryRef::Remote(_) => "remote",
        RepositoryRef::LocalOnly(_) => "local",
    }
}

/// A suggested project for an unassigned repository; never applied by itself.
#[derive(Debug, Serialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum SuggestionView {
    /// Nothing matched.
    None,
    /// One active project matched.
    One { project_id: i64, alias: String },
    /// Several matched; you choose.
    Ambiguous { project_ids: Vec<i64> },
}

impl From<AliasMatch> for SuggestionView {
    fn from(found: AliasMatch) -> Self {
        match found {
            AliasMatch::None => Self::None,
            AliasMatch::One { project, alias } => Self::One {
                project_id: project.0,
                alias,
            },
            AliasMatch::Ambiguous(projects) => Self::Ambiguous {
                project_ids: projects.into_iter().map(|p| p.0).collect(),
            },
        }
    }
}

/// One local clone of a repository.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloneView {
    path: String,
    excluded: bool,
}

/// A repository that can be assigned to a project.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectRepositoryView {
    key: RepositoryKeyView,
    label: String,
    host_kind: &'static str,
    project_id: Option<i64>,
    excluded: bool,
    clones: Vec<CloneView>,
    commits: u64,
    shares_history_with: Vec<String>,
    suggestion: SuggestionView,
}

fn repository_view(known: KnownRepository) -> ProjectRepositoryView {
    ProjectRepositoryView {
        key: RepositoryKeyView::from(&known.repository),
        label: repository_label(&known.repository),
        host_kind: repository_host_kind(&known.repository),
        project_id: known.project.map(|p| p.0),
        excluded: known.excluded,
        clones: known
            .clones
            .into_iter()
            .map(|clone| CloneView {
                path: clone.path,
                excluded: clone.excluded,
            })
            .collect(),
        commits: known.commits,
        shares_history_with: known
            .shares_history_with
            .iter()
            .map(repository_label)
            .collect(),
        suggestion: known.suggestion.into(),
    }
}

/// One alias.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AliasView {
    id: i64,
    kind: AliasKind,
    value: String,
}

/// One project.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectView {
    id: i64,
    name: String,
    description: Option<String>,
    created_at: DateTime<Utc>,
    archived_at: Option<DateTime<Utc>>,
    aliases: Vec<AliasView>,
    /// Evidence items that currently resolve to it.
    evidence_count: u64,
}

/// A mapping that leaves evidence ambiguous.
#[derive(Debug, Serialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ConflictView {
    /// A clone whose remotes belong to different projects.
    Clone { path: String, project_ids: Vec<i64> },
    /// The same alias on several projects.
    Alias {
        alias_kind: AliasKind,
        value: String,
        project_ids: Vec<i64>,
    },
}

/// Everything the Projects section shows.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectOverview {
    projects: Vec<ProjectView>,
    repositories: Vec<ProjectRepositoryView>,
    conflicts: Vec<ConflictView>,
    ambiguous_count: u64,
    unresolved_count: u64,
}

fn project_view(
    project: StoredProject,
    aliases: &[StoredProjectAlias],
    evidence_count: u64,
) -> ProjectView {
    ProjectView {
        aliases: aliases
            .iter()
            .filter(|a| a.project == project.id)
            .map(|a| AliasView {
                id: a.id.0,
                kind: a.alias.kind(),
                value: a.alias.value().to_owned(),
            })
            .collect(),
        id: project.id.0,
        name: project.name,
        description: project.description,
        created_at: project.created_at,
        archived_at: project.archived_at,
        evidence_count,
    }
}

fn ids(projects: impl IntoIterator<Item = ProjectId>) -> Vec<i64> {
    projects.into_iter().map(|p| p.0).collect()
}

fn overview(store: &SqliteStore) -> Result<ProjectOverview, CommandError> {
    let aliases = store.project_aliases()?;
    let counts = store.project_evidence_counts()?;
    let projects = store
        .projects()?
        .into_iter()
        .map(|project| {
            let count = counts.by_project.get(&project.id).copied().unwrap_or(0);
            project_view(project, &aliases, count)
        })
        .collect();
    let conflicts = store
        .project_mapping_conflicts()?
        .into_iter()
        .map(|conflict| match conflict {
            MappingConflict::CloneInSeveralProjects { path, projects, .. } => ConflictView::Clone {
                path,
                project_ids: ids(projects),
            },
            MappingConflict::SharedAlias {
                kind,
                value,
                projects,
            } => ConflictView::Alias {
                alias_kind: kind,
                value,
                project_ids: ids(projects),
            },
        })
        .collect();
    Ok(ProjectOverview {
        projects,
        repositories: store
            .known_repositories()?
            .into_iter()
            .map(repository_view)
            .collect(),
        conflicts,
        ambiguous_count: counts.ambiguous,
        unresolved_count: counts.unresolved,
    })
}

/// Runs `change` on a fresh connection, then returns the updated overview.
async fn change<F>(state: &AppState, change: F) -> Result<ProjectOverview, CommandError>
where
    F: FnOnce(&mut SqliteStore) -> Result<(), CommandError> + Send + 'static,
{
    let db = state.db_path.clone();
    blocking(move || {
        let mut store = open(&db)?;
        change(&mut store)?;
        overview(&store)
    })
    .await
}

/// Projects, repositories (assigned and not), conflicts and how evidence resolves.
#[tauri::command]
pub async fn get_project_overview(
    state: State<'_, AppState>,
) -> Result<ProjectOverview, CommandError> {
    let db = state.db_path.clone();
    blocking(move || overview(&open(&db)?)).await
}

/// Creates a project.
#[tauri::command]
pub async fn create_project(
    state: State<'_, AppState>,
    name: String,
    description: Option<String>,
) -> Result<ProjectOverview, CommandError> {
    change(&state, move |store| {
        store.create_project_with(&name, description.as_deref(), Utc::now())?;
        Ok(())
    })
    .await
}

/// Renames a project and replaces its description.
#[tauri::command]
pub async fn update_project(
    state: State<'_, AppState>,
    project_id: i64,
    name: String,
    description: Option<String>,
) -> Result<ProjectOverview, CommandError> {
    change(&state, move |store| {
        store.update_project(
            ProjectId(project_id),
            &name,
            description.as_deref(),
            Utc::now(),
        )?;
        Ok(())
    })
    .await
}

/// Archives or restores a project. Its mappings are kept.
#[tauri::command]
pub async fn set_project_archived(
    state: State<'_, AppState>,
    project_id: i64,
    archived: bool,
) -> Result<ProjectOverview, CommandError> {
    change(&state, move |store| {
        store.set_project_archived(ProjectId(project_id), archived, Utc::now())?;
        Ok(())
    })
    .await
}

/// Deletes a project with its assignments and aliases. Evidence is never deleted.
#[tauri::command]
pub async fn delete_project(
    state: State<'_, AppState>,
    project_id: i64,
) -> Result<ProjectOverview, CommandError> {
    change(&state, move |store| {
        let deletion = store.delete_project(ProjectId(project_id))?;
        tracing::info!(
            repositories = deletion.repositories,
            aliases = deletion.aliases,
            overrides = deletion.overrides,
            "project deleted"
        );
        Ok(())
    })
    .await
}

/// Assigns a repository to a project.
#[tauri::command]
pub async fn assign_project_repository(
    state: State<'_, AppState>,
    project_id: i64,
    repository: RepositoryKeyView,
) -> Result<ProjectOverview, CommandError> {
    let repository = RepositoryRef::try_from(repository)?;
    change(&state, move |store| {
        store.link_project_repository(ProjectId(project_id), &repository, Utc::now())?;
        Ok(())
    })
    .await
}

/// Removes a repository from a project; it becomes unassigned.
#[tauri::command]
pub async fn unassign_project_repository(
    state: State<'_, AppState>,
    project_id: i64,
    repository: RepositoryKeyView,
) -> Result<ProjectOverview, CommandError> {
    let repository = RepositoryRef::try_from(repository)?;
    change(&state, move |store| {
        store.unlink_project_repository(ProjectId(project_id), &repository)?;
        Ok(())
    })
    .await
}

/// Adds an alias (`name`, `folder` or `title_keyword`) to a project.
#[tauri::command]
pub async fn add_project_alias(
    state: State<'_, AppState>,
    project_id: i64,
    kind: AliasKind,
    value: String,
) -> Result<ProjectOverview, CommandError> {
    let alias = ProjectAlias::new(kind, &value).map_err(|err| {
        CommandError::InvalidInput(ProjectError::InvalidAlias(alias_reason(&err)).to_string())
    })?;
    change(&state, move |store| {
        store.add_project_alias(ProjectId(project_id), &alias, Utc::now())?;
        Ok(())
    })
    .await
}

fn alias_reason(err: &worklog_evidence::EvidenceError) -> String {
    match err {
        worklog_evidence::EvidenceError::InvalidAlias { reason } => (*reason).to_owned(),
        other => other.to_string(),
    }
}

/// Removes an alias.
#[tauri::command]
pub async fn remove_project_alias(
    state: State<'_, AppState>,
    alias_id: i64,
) -> Result<ProjectOverview, CommandError> {
    change(&state, move |store| {
        store.remove_project_alias(worklog_storage::ProjectAliasId(alias_id))?;
        Ok(())
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repository_keys_round_trip_and_are_revalidated() {
        let key =
            RemoteRepositoryKey::from_remote_url("ssh://git@scm.example.com:8443/Grp/App.git")
                .unwrap();
        let view = RepositoryKeyView::from(&RepositoryRef::Remote(key.clone()));
        let json = serde_json::to_value(&view).unwrap();
        assert_eq!(json["type"], "remote");
        assert_eq!(json["port"], 8443);
        let back: RepositoryKeyView = serde_json::from_value(json).unwrap();
        assert_eq!(
            RepositoryRef::try_from(back).unwrap(),
            RepositoryRef::Remote(key)
        );

        let bad: RepositoryKeyView = serde_json::from_value(serde_json::json!({
            "type": "remote", "host": "", "port": null, "path": "x"
        }))
        .unwrap();
        assert!(RepositoryRef::try_from(bad).is_err());
        let local: RepositoryKeyView = serde_json::from_value(
            serde_json::json!({"type": "localOnly", "cloneId": "c:\\src\\x"}),
        )
        .unwrap();
        assert!(matches!(
            RepositoryRef::try_from(local).unwrap(),
            RepositoryRef::LocalOnly(_)
        ));
    }

    #[test]
    fn project_errors_are_shown_as_invalid_input() {
        let json = serde_json::to_value(CommandError::from(ProjectError::RepositoryAssigned {
            project: "App".to_owned(),
        }))
        .unwrap();
        assert_eq!(json["kind"], "invalid_input");
        assert!(json["message"].as_str().unwrap().contains("\"App\""));
    }
}
