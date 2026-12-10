//! GitHub connector commands (ADR-0015): add, rotate or remove a token, choose
//! repositories, check access and Sync Now. Minimal by design; the development evidence
//! dashboard comes later.
//!
//! Tokens arrive from the frontend once, are wrapped in [`Secret`] at once, checked with
//! `GET /user` and stored only in the Windows Credential Manager. They are never returned,
//! logged or written to SQLite. Sync is manual and independent of tracking; one GitHub
//! sync runs at a time.

use chrono::{DateTime, Utc};
use serde::Serialize;
use tauri::State;
use worklog_credentials::{CredentialProvider, Secret, WindowsCredentialStore};
use worklog_evidence::{Provider, RemoteRepositoryKey, RepositoryRef, SyncRunStatus};
use worklog_github::{
    GitHubApi, GitHubError, SyncOptions, SystemWaiter, WaitPolicy, check_access, check_token,
    sync_github, visible_repositories,
};
use worklog_http::UreqClient;
use worklog_storage::{EvidenceSource, EvidenceSourceId, NewEvidenceSource, SqliteStore};

use crate::commands::{blocking, open};
use crate::error::CommandError;
use crate::state::AppState;

const INSTANCE: &str = "github.com";

/// One chosen repository and its last sync.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitHubRepositoryView {
    /// `owner/name`.
    full_name: String,
    excluded: bool,
    /// `ok`, `partial`, `failed`; absent before the first sync.
    status: Option<String>,
    error_code: Option<String>,
    error_detail: Option<String>,
    last_sync_at: Option<DateTime<Utc>>,
    last_ok_at: Option<DateTime<Utc>>,
    pull_requests_seen: u64,
    items_recorded: u64,
}

/// One GitHub connection.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitHubConnectionView {
    source_id: i64,
    login: Option<String>,
    user_id: Option<u64>,
    created_at: DateTime<Utc>,
    /// Whether the Credential Manager still holds its token.
    token_stored: bool,
    /// Why the token could not be read, if it could not.
    token_error: Option<String>,
    repositories: Vec<GitHubRepositoryView>,
}

/// Everything the GitHub panel shows.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitHubOverview {
    connections: Vec<GitHubConnectionView>,
    /// github.com repositories known from your local clones, offered for selection.
    local_repositories: Vec<String>,
    /// Whether bodies of your own items are kept (off by default).
    store_own_bodies: bool,
}

/// Result of adding a connection or replacing its token.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitHubTokenResult {
    login: String,
    warnings: Vec<String>,
    /// Expiry as GitHub reports it.
    expires: Option<String>,
    overview: GitHubOverview,
}

/// A repository the token can see.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VisibleRepositoryView {
    full_name: String,
    private: bool,
    fork: bool,
    selected: bool,
}

/// Repositories the token can see.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VisibleRepositories {
    repositories: Vec<VisibleRepositoryView>,
    /// `false` when GitHub listed more than the app reads (1,000).
    complete: bool,
}

/// One endpoint's answer in an access check.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EndpointCheckView {
    endpoint: &'static str,
    purpose: &'static str,
    allowed: bool,
    accepted_permissions: Option<String>,
    error_code: Option<String>,
    error_detail: Option<String>,
}

/// What one repository's sync did.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitHubRepositorySyncView {
    full_name: String,
    status: String,
    error_code: Option<String>,
    error_detail: Option<String>,
    pull_requests_seen: u64,
    pull_requests_kept: u64,
    items_recorded: u64,
    revisions_added: u64,
    items_skipped: u64,
    marked_not_seen: u64,
}

/// What Sync Now did.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitHubSyncSummary {
    status: String,
    error_code: Option<String>,
    error_detail: Option<String>,
    repositories: Vec<GitHubRepositorySyncView>,
    requests: u64,
    rate_limit_remaining: Option<u64>,
    overview: GitHubOverview,
}

fn github_error(err: GitHubError) -> CommandError {
    match err {
        GitHubError::Store(store) => store.into(),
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

fn status_name(status: SyncRunStatus) -> String {
    status.to_string()
}

fn github_sources(store: &SqliteStore) -> Result<Vec<EvidenceSource>, CommandError> {
    Ok(store
        .evidence_sources()?
        .into_iter()
        .filter(|s| s.provider == Provider::GitHub && s.instance == INSTANCE)
        .collect())
}

fn source(store: &SqliteStore, id: i64) -> Result<EvidenceSource, CommandError> {
    github_sources(store)?
        .into_iter()
        .find(|s| s.id == EvidenceSourceId(id))
        .ok_or_else(|| CommandError::InvalidInput("unknown GitHub connection".to_owned()))
}

/// The token of a connection, or an actionable error when it is gone.
fn token(store: &SqliteStore, id: EvidenceSourceId) -> Result<Secret, CommandError> {
    store
        .connection_secret(&WindowsCredentialStore::new(), id)?
        .ok_or_else(|| CommandError::InvalidInput(GitHubError::TokenMissing.to_string()))
}

/// `owner/name` → its key; anything else is refused.
fn repository(full_name: &str) -> Result<RemoteRepositoryKey, CommandError> {
    let invalid = || CommandError::InvalidInput("enter a repository as owner/name".to_owned());
    let trimmed = full_name.trim();
    let mut parts = trimmed.split('/');
    let (Some(owner), Some(name), None) = (parts.next(), parts.next(), parts.next()) else {
        return Err(invalid());
    };
    let allowed = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    if !allowed(owner) || !allowed(name) {
        return Err(invalid());
    }
    RemoteRepositoryKey::from_remote_url(&format!("https://{INSTANCE}/{owner}/{name}"))
        .map_err(|_| invalid())
}

fn overview(store: &SqliteStore) -> Result<GitHubOverview, CommandError> {
    let credentials = WindowsCredentialStore::new();
    let mut connections = Vec::new();
    for source in github_sources(store)? {
        let (token_stored, token_error) = match store.connection_secret(&credentials, source.id) {
            Ok(secret) => (secret.is_some(), None),
            Err(err) => (false, Some(err.to_string())),
        };
        let repositories = store
            .source_repositories(source.id)?
            .into_iter()
            .map(|repo| {
                let status = repo.status.as_ref();
                GitHubRepositoryView {
                    full_name: repo.key.path().to_owned(),
                    excluded: repo.excluded,
                    status: status.map(|s| status_name(s.status)),
                    error_code: status.and_then(|s| s.error_code.clone()),
                    error_detail: status.and_then(|s| s.error_detail.clone()),
                    last_sync_at: status.map(|s| s.last_sync_at),
                    last_ok_at: status.and_then(|s| s.last_ok_at),
                    pull_requests_seen: status.map_or(0, |s| s.pull_requests_seen),
                    items_recorded: status.map_or(0, |s| s.items_recorded),
                }
            })
            .collect();
        connections.push(GitHubConnectionView {
            source_id: source.id.0,
            login: source.account.as_ref().map(|a| a.login.clone()),
            user_id: source.account.as_ref().map(|a| a.user_id),
            created_at: source.created_at,
            token_stored,
            token_error,
            repositories,
        });
    }
    let mut local_repositories: Vec<String> = store
        .known_repositories()?
        .into_iter()
        .filter(|known| !known.excluded && !known.clones.is_empty())
        .filter_map(|known| match known.repository {
            RepositoryRef::Remote(key) if key.authority() == INSTANCE => {
                Some(key.path().to_owned())
            }
            _ => None,
        })
        .collect();
    local_repositories.sort();
    local_repositories.dedup();
    Ok(GitHubOverview {
        connections,
        local_repositories,
        store_own_bodies: store.retention_settings()?.store_own_bodies,
    })
}

/// The GitHub settings: connections, chosen repositories and their last sync.
#[tauri::command]
pub async fn get_github_overview(
    state: State<'_, AppState>,
) -> Result<GitHubOverview, CommandError> {
    let db = state.db_path.clone();
    blocking(move || overview(&open(&db)?)).await
}

/// Adds a GitHub connection. The token is checked with `GET /user` first; nothing is
/// stored unless GitHub accepts it.
#[tauri::command]
pub async fn add_github_connection(
    state: State<'_, AppState>,
    token: String,
) -> Result<GitHubTokenResult, CommandError> {
    let secret = secret(token)?;
    let db = state.db_path.clone();
    blocking(move || {
        let http = UreqClient::default();
        let waiter = SystemWaiter;
        let api = GitHubApi::new(&http, &secret, &waiter, WaitPolicy::default());
        let check = check_token(&api, &secret).map_err(github_error)?;
        let mut store = open(&db)?;
        if github_sources(&store)?.iter().any(|s| {
            s.account
                .as_ref()
                .is_some_and(|a| a.user_id == check.account.user_id)
        }) {
            return Err(CommandError::InvalidInput(format!(
                "{} is already connected; use Replace token to rotate its token",
                check.account.login
            )));
        }
        let name = store.available_credential_name(CredentialProvider::GitHub, INSTANCE)?;
        let new = NewEvidenceSource::github(check.account.clone(), name);
        let mut credentials = WindowsCredentialStore::new();
        store.add_connection(&mut credentials, &new, &secret, Utc::now())?;
        tracing::info!(login = %check.account.login, "GitHub connection added");
        Ok(GitHubTokenResult {
            login: check.account.login,
            warnings: check.warnings,
            expires: check.expires,
            overview: overview(&store)?,
        })
    })
    .await
}

/// Replaces a connection's token. The new token must belong to the same GitHub account.
#[tauri::command]
pub async fn replace_github_token(
    state: State<'_, AppState>,
    source_id: i64,
    token: String,
) -> Result<GitHubTokenResult, CommandError> {
    let secret = secret(token)?;
    let db = state.db_path.clone();
    blocking(move || {
        let store = open(&db)?;
        let source = self::source(&store, source_id)?;
        let http = UreqClient::default();
        let waiter = SystemWaiter;
        let api = GitHubApi::new(&http, &secret, &waiter, WaitPolicy::default());
        let check = check_token(&api, &secret).map_err(github_error)?;
        if source.account.as_ref().map(|a| a.user_id) != Some(check.account.user_id) {
            return Err(CommandError::InvalidInput(format!(
                "this token belongs to {}, not to the connected account; add it as a new \
                 connection instead",
                check.account.login
            )));
        }
        store.replace_connection_secret(&mut WindowsCredentialStore::new(), source.id, &secret)?;
        tracing::info!(source = source.id.0, "GitHub token replaced");
        Ok(GitHubTokenResult {
            login: check.account.login,
            warnings: check.warnings,
            expires: check.expires,
            overview: overview(&store)?,
        })
    })
    .await
}

/// Removes a connection: its token is deleted from the Credential Manager, and only the
/// evidence no other source observes is removed.
#[tauri::command]
pub async fn remove_github_connection(
    state: State<'_, AppState>,
    source_id: i64,
) -> Result<GitHubOverview, CommandError> {
    let db = state.db_path.clone();
    let lock = state.github_sync.clone();
    blocking(move || {
        let Ok(_guard) = lock.try_lock() else {
            return Err(CommandError::InvalidInput(
                "a GitHub sync is running; remove the connection when it has finished".to_owned(),
            ));
        };
        let mut store = open(&db)?;
        let source = self::source(&store, source_id)?;
        let summary =
            store.remove_evidence_source(source.id, &mut WindowsCredentialStore::new())?;
        tracing::info!(source = source.id.0, ?summary, "GitHub connection removed");
        overview(&store)
    })
    .await
}

/// Repositories the connection's token can see, marked when chosen.
#[tauri::command]
pub async fn list_github_repositories(
    state: State<'_, AppState>,
    source_id: i64,
) -> Result<VisibleRepositories, CommandError> {
    let db = state.db_path.clone();
    blocking(move || {
        let store = open(&db)?;
        let source = self::source(&store, source_id)?;
        let secret = token(&store, source.id)?;
        let chosen: Vec<RemoteRepositoryKey> = store
            .source_repositories(source.id)?
            .into_iter()
            .map(|r| r.key)
            .collect();
        let http = UreqClient::default();
        let waiter = SystemWaiter;
        let api = GitHubApi::new(&http, &secret, &waiter, WaitPolicy::default());
        let (repositories, complete) = visible_repositories(&api).map_err(github_error)?;
        Ok(VisibleRepositories {
            repositories: repositories
                .into_iter()
                .map(|repo| VisibleRepositoryView {
                    selected: chosen.contains(&repo.key),
                    full_name: repo.key.path().to_owned(),
                    private: repo.private,
                    fork: repo.fork,
                })
                .collect(),
            complete,
        })
    })
    .await
}

/// Chooses or unchooses a repository for a connection. Unchoosing stops future syncs;
/// evidence already collected stays (remove the connection or exclude the repository to
/// delete it).
#[tauri::command]
pub async fn set_github_repository_selected(
    state: State<'_, AppState>,
    source_id: i64,
    full_name: String,
    selected: bool,
) -> Result<GitHubOverview, CommandError> {
    let key = repository(&full_name)?;
    let db = state.db_path.clone();
    blocking(move || {
        let mut store = open(&db)?;
        let source = self::source(&store, source_id)?;
        if selected {
            if !store.add_source_repository(source.id, &key, Utc::now())? {
                return Err(CommandError::InvalidInput(
                    "this repository is excluded; it is never collected".to_owned(),
                ));
            }
        } else {
            store.remove_source_repository(source.id, &key)?;
        }
        overview(&store)
    })
    .await
}

/// Calls each endpoint the sync uses once for a repository and reports, per endpoint,
/// whether the token may use it and which permission GitHub names for it. Nothing is
/// stored.
#[tauri::command]
pub async fn check_github_access(
    state: State<'_, AppState>,
    source_id: i64,
    full_name: String,
) -> Result<Vec<EndpointCheckView>, CommandError> {
    let key = repository(&full_name)?;
    let db = state.db_path.clone();
    blocking(move || {
        let store = open(&db)?;
        let source = self::source(&store, source_id)?;
        let secret = token(&store, source.id)?;
        drop(store);
        let http = UreqClient::default();
        let waiter = SystemWaiter;
        let api = GitHubApi::new(&http, &secret, &waiter, WaitPolicy::default());
        let checks = check_access(&api, &key).map_err(github_error)?;
        Ok(checks
            .into_iter()
            .map(|c| EndpointCheckView {
                endpoint: c.endpoint,
                purpose: c.purpose,
                allowed: c.allowed,
                accepted_permissions: c.accepted_permissions,
                error_code: c.error_code,
                error_detail: c.error_detail,
            })
            .collect())
    })
    .await
}

/// Sync Now for one connection: collects pull requests, your reviews and comments, and
/// review requests from the chosen repositories. Works whether or not tracking runs.
#[tauri::command]
pub async fn sync_github_now(
    state: State<'_, AppState>,
    source_id: i64,
) -> Result<GitHubSyncSummary, CommandError> {
    let db = state.db_path.clone();
    let lock = state.github_sync.clone();
    blocking(move || {
        let Ok(_guard) = lock.try_lock() else {
            return Err(CommandError::InvalidInput(
                "a GitHub sync is already running".to_owned(),
            ));
        };
        let mut store = open(&db)?;
        let source = self::source(&store, source_id)?;
        let secret = token(&store, source.id)?;
        let http = UreqClient::default();
        let waiter = SystemWaiter;
        let api = GitHubApi::new(&http, &secret, &waiter, WaitPolicy::default());
        let report = sync_github(&mut store, &api, source.id, SyncOptions::default())
            .map_err(github_error)?;
        Ok(GitHubSyncSummary {
            status: status_name(report.status),
            error_code: report.error_code,
            error_detail: report.error_detail,
            repositories: report
                .repositories
                .into_iter()
                .map(|r| GitHubRepositorySyncView {
                    full_name: r.key.path().to_owned(),
                    status: status_name(r.status),
                    error_code: r.error_code,
                    error_detail: r.error_detail,
                    pull_requests_seen: r.pull_requests_seen,
                    pull_requests_kept: r.pull_requests_kept,
                    items_recorded: r.items_recorded,
                    revisions_added: r.revisions_added,
                    items_skipped: r.items_skipped,
                    marked_not_seen: r.marked_not_seen,
                })
                .collect(),
            requests: report.requests,
            rate_limit_remaining: report.rate_limit_remaining,
            overview: overview(&store)?,
        })
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repository_names_must_be_owner_slash_name() {
        assert_eq!(repository(" acme/app ").unwrap().path(), "acme/app");
        for bad in [
            "acme",
            "acme/app/x",
            "/app",
            "acme/",
            "ac me/app",
            "https://x/y",
            "a/b?c",
        ] {
            assert!(repository(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn tokens_are_trimmed_and_never_echoed() {
        let err = secret("   ".to_owned()).unwrap_err();
        assert!(!err.to_string().contains("   x"));
        assert_eq!(
            secret(" github_pat_x \n".to_owned()).unwrap().expose(),
            "github_pat_x"
        );
    }
}
