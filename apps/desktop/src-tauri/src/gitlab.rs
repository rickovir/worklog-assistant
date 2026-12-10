//! GitLab Self-Managed connector commands (ADR-0016): add a connection to an instance
//! you name, rotate or remove its token, choose projects, check access and Sync Now.
//! Minimal by design; the development evidence dashboard comes later.
//!
//! Tokens arrive from the frontend once, are wrapped in [`Secret`] at once, checked
//! against the instance and stored only in the Windows Credential Manager. They are never
//! returned, logged or written to SQLite. Sync is manual and independent of tracking; one
//! GitLab sync runs at a time.

use chrono::{DateTime, Utc};
use serde::Serialize;
use tauri::State;
use worklog_credentials::{CredentialProvider, Secret, WindowsCredentialStore};
use worklog_evidence::{
    GitLabInstance, Provider, RemoteRepositoryKey, RepositoryRef, SyncRunStatus,
};
use worklog_gitlab::{
    GitLabApi, GitLabError, SyncOptions, SystemWaiter, WaitPolicy, check_access, check_token,
    project_path, sync_gitlab, visible_projects,
};
use worklog_http::UreqClient;
use worklog_storage::{EvidenceSource, EvidenceSourceId, NewEvidenceSource, SqliteStore};

use crate::commands::{blocking, open};
use crate::error::CommandError;
use crate::state::AppState;

/// One chosen project and its last sync.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitLabProjectView {
    /// `group/sub/project`, on the instance.
    path: String,
    excluded: bool,
    /// `ok`, `partial`, `failed`; absent before the first sync.
    status: Option<String>,
    error_code: Option<String>,
    error_detail: Option<String>,
    last_sync_at: Option<DateTime<Utc>>,
    merge_requests_seen: u64,
    items_recorded: u64,
}

/// One GitLab connection.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitLabConnectionView {
    source_id: i64,
    /// `host` or `host:port`.
    instance: String,
    base_url: Option<String>,
    username: Option<String>,
    user_id: Option<u64>,
    created_at: DateTime<Utc>,
    /// Whether the Credential Manager still holds its token.
    token_stored: bool,
    /// Why the token could not be read, if it could not.
    token_error: Option<String>,
    projects: Vec<GitLabProjectView>,
    /// Projects on this instance known from your local clones, offered for selection.
    local_projects: Vec<String>,
}

/// Everything the GitLab panel shows.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitLabOverview {
    connections: Vec<GitLabConnectionView>,
    /// Whether bodies of your own items are kept (off by default).
    store_own_bodies: bool,
}

/// Result of adding a connection or replacing its token.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitLabTokenResult {
    username: String,
    warnings: Vec<String>,
    scopes: Option<Vec<String>>,
    expires: Option<String>,
    version: Option<String>,
    overview: GitLabOverview,
}

/// A project you are a member of.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VisibleProjectView {
    path: String,
    archived: bool,
    selected: bool,
}

/// Projects you are a member of.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VisibleProjects {
    projects: Vec<VisibleProjectView>,
    /// `false` when GitLab listed more than the app reads (1,000).
    complete: bool,
}

/// One endpoint's answer in an access check.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitLabEndpointCheckView {
    endpoint: &'static str,
    purpose: &'static str,
    allowed: bool,
    error_code: Option<String>,
    error_detail: Option<String>,
}

/// What one project's sync did.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitLabProjectSyncView {
    path: String,
    status: String,
    error_code: Option<String>,
    error_detail: Option<String>,
    merge_requests_seen: u64,
    merge_requests_kept: u64,
    items_recorded: u64,
    revisions_added: u64,
    items_skipped: u64,
    marked_not_seen: u64,
    approvals_without_time: u64,
    approvals_unavailable: u64,
}

/// What Sync Now did.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitLabSyncSummary {
    status: String,
    error_code: Option<String>,
    error_detail: Option<String>,
    projects: Vec<GitLabProjectSyncView>,
    requests: u64,
    rate_limit_remaining: Option<u64>,
    gitlab_version: Option<String>,
    approval_history: bool,
    overview: GitLabOverview,
}

fn gitlab_error(err: GitLabError) -> CommandError {
    match err {
        GitLabError::Store(store) => store.into(),
        other => CommandError::InvalidInput(other.to_string()),
    }
}

fn secret(token: String) -> Result<Secret, CommandError> {
    let trimmed = token.trim();
    let token = if trimmed.len() == token.len() {
        token
    } else {
        trimmed.to_owned()
    };
    Secret::new(token).map_err(|err| CommandError::InvalidInput(err.to_string()))
}

/// The instance address as entered; `https://` is added when no scheme is given.
fn instance(base_url: &str) -> Result<GitLabInstance, CommandError> {
    let trimmed = base_url.trim();
    let url = if trimmed.contains("://") {
        trimmed.to_owned()
    } else {
        format!("https://{trimmed}")
    };
    GitLabInstance::from_base_url(&url).map_err(|err| {
        CommandError::InvalidInput(format!(
            "enter the GitLab address as https://host, https://host:port or \
             https://host/path ({err})"
        ))
    })
}

fn gitlab_sources(store: &SqliteStore) -> Result<Vec<EvidenceSource>, CommandError> {
    Ok(store
        .evidence_sources()?
        .into_iter()
        .filter(|s| s.provider == Provider::GitLab)
        .collect())
}

fn source(store: &SqliteStore, id: i64) -> Result<EvidenceSource, CommandError> {
    gitlab_sources(store)?
        .into_iter()
        .find(|s| s.id == EvidenceSourceId(id))
        .ok_or_else(|| CommandError::InvalidInput("unknown GitLab connection".to_owned()))
}

/// The instance of a stored connection.
fn source_instance(source: &EvidenceSource) -> Result<GitLabInstance, CommandError> {
    let base = source
        .base_url
        .as_deref()
        .ok_or_else(|| CommandError::Internal("GitLab connection without address".to_owned()))?;
    GitLabInstance::from_base_url(base)
        .map_err(|err| CommandError::Internal(format!("stored GitLab address: {err}")))
}

/// The token of a connection, or an actionable error when it is gone.
fn token(store: &SqliteStore, id: EvidenceSourceId) -> Result<Secret, CommandError> {
    store
        .connection_secret(&WindowsCredentialStore::new(), id)?
        .ok_or_else(|| CommandError::InvalidInput(GitLabError::TokenMissing.to_string()))
}

/// `group/sub/project` on `instance` → its key; anything else is refused.
fn project(instance: &GitLabInstance, path: &str) -> Result<RemoteRepositoryKey, CommandError> {
    let invalid = || {
        CommandError::InvalidInput(
            "enter a project as group/project or group/sub/project".to_owned(),
        )
    };
    let path = path.trim().trim_matches('/');
    let segments: Vec<&str> = path.split('/').collect();
    let allowed = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    if segments.len() < 2 || !segments.iter().all(|s| allowed(s)) {
        return Err(invalid());
    }
    RemoteRepositoryKey::from_remote_url(&format!("{}/{path}", instance.base_url()))
        .map_err(|_| invalid())
}

fn path_on(instance: &GitLabInstance, key: &RemoteRepositoryKey) -> String {
    project_path(instance, key).unwrap_or(key.path()).to_owned()
}

fn overview(store: &SqliteStore) -> Result<GitLabOverview, CommandError> {
    let credentials = WindowsCredentialStore::new();
    let known = store.known_repositories()?;
    let mut connections = Vec::new();
    for source in gitlab_sources(store)? {
        let instance = source_instance(&source)?;
        let (token_stored, token_error) = match store.connection_secret(&credentials, source.id) {
            Ok(secret) => (secret.is_some(), None),
            Err(err) => (false, Some(err.to_string())),
        };
        let projects = store
            .source_repositories(source.id)?
            .into_iter()
            .map(|repo| {
                let status = repo.status.as_ref();
                GitLabProjectView {
                    path: path_on(&instance, &repo.key),
                    excluded: repo.excluded,
                    status: status.map(|s| s.status.to_string()),
                    error_code: status.and_then(|s| s.error_code.clone()),
                    error_detail: status.and_then(|s| s.error_detail.clone()),
                    last_sync_at: status.map(|s| s.last_sync_at),
                    merge_requests_seen: status.map_or(0, |s| s.pull_requests_seen),
                    items_recorded: status.map_or(0, |s| s.items_recorded),
                }
            })
            .collect();
        let mut local_projects: Vec<String> = known
            .iter()
            .filter(|k| !k.excluded && !k.clones.is_empty())
            .filter_map(|k| match &k.repository {
                RepositoryRef::Remote(key) => project_path(&instance, key).map(str::to_owned),
                RepositoryRef::LocalOnly(_) => None,
            })
            .collect();
        local_projects.sort();
        local_projects.dedup();
        connections.push(GitLabConnectionView {
            source_id: source.id.0,
            instance: source.instance.clone(),
            base_url: source.base_url.clone(),
            username: source.account.as_ref().map(|a| a.login.clone()),
            user_id: source.account.as_ref().map(|a| a.user_id),
            created_at: source.created_at,
            token_stored,
            token_error,
            projects,
            local_projects,
        });
    }
    Ok(GitLabOverview {
        connections,
        store_own_bodies: store.retention_settings()?.store_own_bodies,
    })
}

/// The GitLab settings: connections, chosen projects and their last sync.
#[tauri::command]
pub async fn get_gitlab_overview(
    state: State<'_, AppState>,
) -> Result<GitLabOverview, CommandError> {
    let db = state.db_path.clone();
    blocking(move || overview(&open(&db)?)).await
}

/// Adds a connection to a GitLab Self-Managed instance. The token is checked against the
/// instance first; nothing is stored unless GitLab accepts it with `read_api`.
#[tauri::command]
pub async fn add_gitlab_connection(
    state: State<'_, AppState>,
    base_url: String,
    token: String,
) -> Result<GitLabTokenResult, CommandError> {
    let instance = instance(&base_url)?;
    let secret = secret(token)?;
    let db = state.db_path.clone();
    blocking(move || {
        let http = UreqClient::default();
        let waiter = SystemWaiter;
        let api = GitLabApi::new(&http, &instance, &secret, &waiter, WaitPolicy::default());
        let check = check_token(&api, &secret).map_err(gitlab_error)?;
        let mut store = open(&db)?;
        if gitlab_sources(&store)?.iter().any(|s| {
            s.instance == instance.key()
                && s.account
                    .as_ref()
                    .is_some_and(|a| a.user_id == check.account.user_id)
        }) {
            return Err(CommandError::InvalidInput(format!(
                "{} on {} is already connected; use Replace token to rotate its token",
                check.account.login,
                instance.key()
            )));
        }
        let name = store.available_credential_name(CredentialProvider::GitLab, instance.key())?;
        let new = NewEvidenceSource::gitlab(&instance, check.account.clone(), name);
        let mut credentials = WindowsCredentialStore::new();
        store.add_connection(&mut credentials, &new, &secret, Utc::now())?;
        tracing::info!(instance = instance.key(), username = %check.account.login, "GitLab connection added");
        Ok(GitLabTokenResult {
            username: check.account.login,
            warnings: check.warnings,
            scopes: check.scopes,
            expires: check.expires,
            version: check.version,
            overview: overview(&store)?,
        })
    })
    .await
}

/// Replaces a connection's token. The new token must belong to the same account on the
/// same instance.
#[tauri::command]
pub async fn replace_gitlab_token(
    state: State<'_, AppState>,
    source_id: i64,
    token: String,
) -> Result<GitLabTokenResult, CommandError> {
    let secret = secret(token)?;
    let db = state.db_path.clone();
    blocking(move || {
        let store = open(&db)?;
        let source = self::source(&store, source_id)?;
        let instance = source_instance(&source)?;
        let http = UreqClient::default();
        let waiter = SystemWaiter;
        let api = GitLabApi::new(&http, &instance, &secret, &waiter, WaitPolicy::default());
        let check = check_token(&api, &secret).map_err(gitlab_error)?;
        if source.account.as_ref().map(|a| a.user_id) != Some(check.account.user_id) {
            return Err(CommandError::InvalidInput(format!(
                "this token belongs to {}, not to the connected account; add it as a new \
                 connection instead",
                check.account.login
            )));
        }
        store.replace_connection_secret(&mut WindowsCredentialStore::new(), source.id, &secret)?;
        tracing::info!(source = source.id.0, "GitLab token replaced");
        Ok(GitLabTokenResult {
            username: check.account.login,
            warnings: check.warnings,
            scopes: check.scopes,
            expires: check.expires,
            version: check.version,
            overview: overview(&store)?,
        })
    })
    .await
}

/// Removes a connection: its token is deleted from the Credential Manager, and only the
/// evidence no other source observes is removed.
#[tauri::command]
pub async fn remove_gitlab_connection(
    state: State<'_, AppState>,
    source_id: i64,
) -> Result<GitLabOverview, CommandError> {
    let db = state.db_path.clone();
    let lock = state.gitlab_sync.clone();
    blocking(move || {
        let Ok(_guard) = lock.try_lock() else {
            return Err(CommandError::InvalidInput(
                "a GitLab sync is running; remove the connection when it has finished".to_owned(),
            ));
        };
        let mut store = open(&db)?;
        let source = self::source(&store, source_id)?;
        let summary =
            store.remove_evidence_source(source.id, &mut WindowsCredentialStore::new())?;
        tracing::info!(source = source.id.0, ?summary, "GitLab connection removed");
        overview(&store)
    })
    .await
}

/// Projects you are a member of on the connection's instance, marked when chosen.
#[tauri::command]
pub async fn list_gitlab_projects(
    state: State<'_, AppState>,
    source_id: i64,
) -> Result<VisibleProjects, CommandError> {
    let db = state.db_path.clone();
    blocking(move || {
        let store = open(&db)?;
        let source = self::source(&store, source_id)?;
        let instance = source_instance(&source)?;
        let secret = token(&store, source.id)?;
        let chosen: Vec<RemoteRepositoryKey> = store
            .source_repositories(source.id)?
            .into_iter()
            .map(|r| r.key)
            .collect();
        drop(store);
        let http = UreqClient::default();
        let waiter = SystemWaiter;
        let api = GitLabApi::new(&http, &instance, &secret, &waiter, WaitPolicy::default());
        let (projects, complete) = visible_projects(&api).map_err(gitlab_error)?;
        Ok(VisibleProjects {
            projects: projects
                .into_iter()
                .map(|p| VisibleProjectView {
                    selected: chosen.contains(&p.key),
                    path: path_on(&instance, &p.key),
                    archived: p.archived,
                })
                .collect(),
            complete,
        })
    })
    .await
}

/// Chooses or unchooses a project for a connection. Unchoosing stops future syncs;
/// evidence already collected stays.
#[tauri::command]
pub async fn set_gitlab_project_selected(
    state: State<'_, AppState>,
    source_id: i64,
    path: String,
    selected: bool,
) -> Result<GitLabOverview, CommandError> {
    let db = state.db_path.clone();
    blocking(move || {
        let mut store = open(&db)?;
        let source = self::source(&store, source_id)?;
        let key = project(&source_instance(&source)?, &path)?;
        if selected {
            if !store.add_source_repository(source.id, &key, Utc::now())? {
                return Err(CommandError::InvalidInput(
                    "this project is excluded; it is never collected".to_owned(),
                ));
            }
        } else {
            store.remove_source_repository(source.id, &key)?;
        }
        overview(&store)
    })
    .await
}

/// Calls each endpoint the sync uses once for a project and reports, per endpoint,
/// whether it answered. Nothing is stored.
#[tauri::command]
pub async fn check_gitlab_access(
    state: State<'_, AppState>,
    source_id: i64,
    path: String,
) -> Result<Vec<GitLabEndpointCheckView>, CommandError> {
    let db = state.db_path.clone();
    blocking(move || {
        let store = open(&db)?;
        let source = self::source(&store, source_id)?;
        let instance = source_instance(&source)?;
        let key = project(&instance, &path)?;
        let secret = token(&store, source.id)?;
        drop(store);
        let http = UreqClient::default();
        let waiter = SystemWaiter;
        let api = GitLabApi::new(&http, &instance, &secret, &waiter, WaitPolicy::default());
        let checks = check_access(&api, &key).map_err(gitlab_error)?;
        Ok(checks
            .into_iter()
            .map(|c| GitLabEndpointCheckView {
                endpoint: c.endpoint,
                purpose: c.purpose,
                allowed: c.allowed,
                error_code: c.error_code,
                error_detail: c.error_detail,
            })
            .collect())
    })
    .await
}

/// Sync Now for one connection: merge requests, your comments, approvals and
/// unapprovals, and reviewer requests from the chosen projects. Works whether or not
/// tracking runs.
#[tauri::command]
pub async fn sync_gitlab_now(
    state: State<'_, AppState>,
    source_id: i64,
) -> Result<GitLabSyncSummary, CommandError> {
    let db = state.db_path.clone();
    let lock = state.gitlab_sync.clone();
    blocking(move || {
        let Ok(_guard) = lock.try_lock() else {
            return Err(CommandError::InvalidInput(
                "a GitLab sync is already running".to_owned(),
            ));
        };
        let mut store = open(&db)?;
        let source = self::source(&store, source_id)?;
        let instance = source_instance(&source)?;
        let secret = token(&store, source.id)?;
        let http = UreqClient::default();
        let waiter = SystemWaiter;
        let api = GitLabApi::new(&http, &instance, &secret, &waiter, WaitPolicy::default());
        let report = sync_gitlab(&mut store, &api, source.id, SyncOptions::default())
            .map_err(gitlab_error)?;
        let status = |s: SyncRunStatus| s.to_string();
        Ok(GitLabSyncSummary {
            status: status(report.status),
            error_code: report.error_code,
            error_detail: report.error_detail,
            projects: report
                .projects
                .into_iter()
                .map(|p| GitLabProjectSyncView {
                    path: path_on(&instance, &p.key),
                    status: status(p.status),
                    error_code: p.error_code,
                    error_detail: p.error_detail,
                    merge_requests_seen: p.merge_requests_seen,
                    merge_requests_kept: p.merge_requests_kept,
                    items_recorded: p.items_recorded,
                    revisions_added: p.revisions_added,
                    items_skipped: p.items_skipped,
                    marked_not_seen: p.marked_not_seen,
                    approvals_without_time: p.approvals_without_time,
                    approvals_unavailable: p.approvals_unavailable,
                })
                .collect(),
            requests: report.requests,
            rate_limit_remaining: report.rate_limit_remaining,
            gitlab_version: report.gitlab_version,
            approval_history: report.approval_history,
            overview: overview(&store)?,
        })
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instance_addresses_are_https_with_optional_port_and_path() {
        assert_eq!(
            instance("scm.example.com").unwrap().key(),
            "scm.example.com"
        );
        assert_eq!(
            instance(" https://scm.example.com:8443/gitlab/ ")
                .unwrap()
                .base_url(),
            "https://scm.example.com:8443/gitlab"
        );
        for bad in [
            "http://scm.example.com",
            "https://u:p@scm.example.com",
            "https://x?y",
            "",
        ] {
            assert!(instance(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn project_paths_are_checked_and_keep_the_instance_path() {
        let prefixed = instance("https://scm.example.com:8443/gitlab").unwrap();
        let key = project(&prefixed, " acme/sub/app ").unwrap();
        assert_eq!(key.authority(), "scm.example.com:8443");
        assert_eq!(path_on(&prefixed, &key), "acme/sub/app");
        for bad in ["acme", "acme/", "ac me/app", "https://x/y", "a/b?c", "a//b"] {
            assert!(project(&prefixed, bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn tokens_are_trimmed() {
        assert_eq!(
            secret(" glpat-x \n".to_owned()).unwrap().expose(),
            "glpat-x"
        );
        assert!(secret("   ".to_owned()).is_err());
    }
}
