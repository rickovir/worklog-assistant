//! Local Git collector commands (ADR-0013): scan roots, manual repositories, identities,
//! repository status and Sync Now. Minimal by design; the development evidence
//! dashboard comes later.
//!
//! Sync Now is independent of tracking: it opens its own database connection and works
//! whether or not a session is running. One sync runs at a time.

use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::Serialize;
use tauri::{AppHandle, Manager, State};
use tauri_plugin_dialog::DialogExt;
use worklog_evidence::{Email, IdentitySource, LocalCloneId, github_noreply_emails};
use worklog_git::{Git, ScanOptions, exclude_repository, forget_repository, sync_local_git};
use worklog_storage::{
    GitRepositoryState, GitRepositoryStatus, HeadState, SqliteStore, StoredGitIdentity,
};

use crate::commands::{blocking, open};
use crate::error::CommandError;
use crate::state::AppState;

/// The Git executable in use, or why there is none.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitExecutableView {
    path: Option<String>,
    version: Option<String>,
    error: Option<String>,
}

/// One configured address.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IdentityView {
    email: String,
    enabled: bool,
    /// Where it came from, in words.
    sources: Vec<String>,
    /// Added by you (removable); otherwise discovered (can only be switched off).
    user_added: bool,
}

/// One repository and its last sync.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RepositoryView {
    path: String,
    /// The clone id, for exclude/forget; absent when the folder could not be read.
    clone_id: Option<String>,
    state: &'static str,
    error_code: Option<String>,
    error_detail: Option<String>,
    /// `main`, `detached at 1a2b3c4`, `no commits yet`.
    head: Option<String>,
    worktree_count: u32,
    commits_added: u64,
    last_sync_at: DateTime<Utc>,
    last_ok_at: Option<DateTime<Utc>>,
    manual: bool,
}

/// Everything the Git settings panel shows.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitOverview {
    git: GitExecutableView,
    scan_roots: Vec<String>,
    manual_repositories: Vec<String>,
    identities: Vec<IdentityView>,
    repositories: Vec<RepositoryView>,
}

/// What Sync Now did.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitSyncSummary {
    status: String,
    repositories: usize,
    failed: usize,
    commits_found: usize,
    revisions_added: usize,
    scan_truncated: bool,
    missing_roots: Vec<String>,
    overview: GitOverview,
}

fn state_name(state: GitRepositoryState) -> &'static str {
    match state {
        GitRepositoryState::Ok => "ok",
        GitRepositoryState::Unreadable => "unreadable",
        GitRepositoryState::Failed => "failed",
        GitRepositoryState::Excluded => "excluded",
        GitRepositoryState::Missing => "missing",
    }
}

fn head_label(head: &HeadState) -> String {
    match head {
        HeadState::Branch { name, .. } => {
            name.strip_prefix("refs/heads/").unwrap_or(name).to_owned()
        }
        HeadState::Detached { sha } => format!("detached at {}", &sha[..sha.len().min(7)]),
        HeadState::Unborn => "no commits yet".to_owned(),
    }
}

fn source_label(source: &IdentitySource) -> String {
    match source {
        IdentitySource::GlobalGitConfig => "global Git config".to_owned(),
        IdentitySource::RepositoryGitConfig { clone } => {
            format!("repository config ({})", clone.as_str())
        }
        IdentitySource::GitHubNoReply => "GitHub no-reply".to_owned(),
        IdentitySource::GitLabProfile { instance } => format!("GitLab profile ({instance})"),
        IdentitySource::Manual => "added by hand".to_owned(),
        // Future sources.
        #[allow(unreachable_patterns, reason = "IdentitySource may grow")]
        _ => "other".to_owned(),
    }
}

fn identity_view(identity: StoredGitIdentity) -> IdentityView {
    IdentityView {
        user_added: identity.is_user_added(),
        email: identity.email.as_str().to_owned(),
        enabled: identity.enabled,
        sources: identity.sources.iter().map(source_label).collect(),
    }
}

fn path_key(path: &str) -> Option<LocalCloneId> {
    LocalCloneId::from_worktree_path(path).ok()
}

fn repository_view(status: GitRepositoryStatus, manual: &[LocalCloneId]) -> RepositoryView {
    let is_manual = path_key(&status.path).is_some_and(|key| manual.contains(&key));
    RepositoryView {
        clone_id: status.clone.map(|id| id.as_str().to_owned()),
        state: state_name(status.state),
        error_code: status.error_code,
        error_detail: status.error_detail,
        head: status.head.as_ref().map(head_label),
        worktree_count: status.worktree_count,
        commits_added: status.commits_added,
        last_sync_at: status.last_sync_at,
        last_ok_at: status.last_ok_at,
        manual: is_manual,
        path: status.path,
    }
}

fn locate_git() -> Result<Git, String> {
    Git::locate(None).map_err(|err| err.to_string())
}

fn git_view(git: &Result<Git, String>) -> GitExecutableView {
    match git {
        Ok(git) => GitExecutableView {
            path: Some(git.path().display().to_string()),
            version: Some(git.version().to_owned()),
            error: None,
        },
        Err(message) => GitExecutableView {
            path: None,
            version: None,
            error: Some(message.clone()),
        },
    }
}

fn overview(store: &SqliteStore, git: &Result<Git, String>) -> Result<GitOverview, CommandError> {
    let manual = store.manual_git_repositories()?;
    let manual_keys: Vec<LocalCloneId> = manual.iter().filter_map(|m| path_key(&m.path)).collect();
    Ok(GitOverview {
        git: git_view(git),
        scan_roots: store
            .git_scan_roots()?
            .into_iter()
            .map(|root| root.path)
            .collect(),
        manual_repositories: manual.into_iter().map(|m| m.path).collect(),
        identities: store
            .git_identities()?
            .into_iter()
            .map(identity_view)
            .collect(),
        repositories: store
            .git_repositories()?
            .into_iter()
            .map(|status| repository_view(status, &manual_keys))
            .collect(),
    })
}

/// A folder entered in the UI must be an absolute path to an existing folder. It is only
/// ever scanned or read with Git's read-only commands.
fn folder(path: &str) -> Result<String, CommandError> {
    let trimmed = path.trim();
    let candidate = Path::new(trimmed);
    if !candidate.is_absolute() {
        return Err(CommandError::InvalidInput(
            "enter a full folder path, for example C:\\Users\\me\\source".to_owned(),
        ));
    }
    if !candidate.is_dir() {
        return Err(CommandError::InvalidInput(
            "that folder does not exist or cannot be opened".to_owned(),
        ));
    }
    Ok(trimmed.to_owned())
}

fn email(text: &str) -> Result<Email, CommandError> {
    Email::parse(text).map_err(|_| {
        CommandError::InvalidInput("enter an email address like me@example.com".to_owned())
    })
}

fn clone_id(text: &str) -> Result<LocalCloneId, CommandError> {
    LocalCloneId::from_worktree_path(text)
        .map_err(|_| CommandError::InvalidInput("unknown repository".to_owned()))
}

/// Runs `change` on a fresh connection, then returns the updated overview.
async fn change<F>(state: &AppState, change: F) -> Result<GitOverview, CommandError>
where
    F: FnOnce(&mut SqliteStore) -> Result<(), CommandError> + Send + 'static,
{
    let db = state.db_path.clone();
    blocking(move || {
        let mut store = open(&db)?;
        change(&mut store)?;
        overview(&store, &locate_git())
    })
    .await
}

/// The Git settings: executable, scan roots, repositories, identities and status.
#[tauri::command]
pub async fn get_git_overview(state: State<'_, AppState>) -> Result<GitOverview, CommandError> {
    let db = state.db_path.clone();
    blocking(move || overview(&open(&db)?, &locate_git())).await
}

/// Opens the native folder picker; `null` when cancelled. The path is chosen on the Rust
/// side.
#[tauri::command]
pub async fn choose_git_folder(app: AppHandle) -> Result<Option<String>, CommandError> {
    blocking(move || {
        let mut dialog = app.dialog().file().set_title("Choose a folder");
        if let Some(window) = app.get_webview_window("main") {
            dialog = dialog.set_parent(&window);
        }
        let Some(choice) = dialog.blocking_pick_folder() else {
            return Ok(None);
        };
        let path: PathBuf = choice
            .into_path()
            .map_err(|err| CommandError::Internal(format!("unusable folder: {err}")))?;
        Ok(Some(path.display().to_string()))
    })
    .await
}

/// Adds a folder to scan for repositories.
#[tauri::command]
pub async fn add_git_scan_root(
    state: State<'_, AppState>,
    path: String,
) -> Result<GitOverview, CommandError> {
    let path = folder(&path)?;
    change(&state, move |store| {
        store.add_git_scan_root(&path, Utc::now())?;
        Ok(())
    })
    .await
}

/// Stops scanning a folder. Evidence already collected is kept.
#[tauri::command]
pub async fn remove_git_scan_root(
    state: State<'_, AppState>,
    path: String,
) -> Result<GitOverview, CommandError> {
    change(&state, move |store| {
        store.remove_git_scan_root(&path)?;
        Ok(())
    })
    .await
}

/// Registers one repository by hand (its top folder, containing `.git`).
#[tauri::command]
pub async fn add_git_repository(
    state: State<'_, AppState>,
    path: String,
) -> Result<GitOverview, CommandError> {
    let path = folder(&path)?;
    if !worklog_git::has_git_entry(Path::new(&path)) {
        return Err(CommandError::InvalidInput(
            "this folder has no .git entry; choose the repository's top folder".to_owned(),
        ));
    }
    change(&state, move |store| {
        store.add_manual_git_repository(&path, Utc::now())?;
        Ok(())
    })
    .await
}

/// Unregisters a repository added by hand. Evidence already collected is kept; use
/// exclude or forget to remove it.
#[tauri::command]
pub async fn remove_git_repository(
    state: State<'_, AppState>,
    path: String,
) -> Result<GitOverview, CommandError> {
    change(&state, move |store| {
        store.remove_manual_git_repository(&path)?;
        Ok(())
    })
    .await
}

/// Excludes a repository: its commits are deleted (unless another source still observes
/// them) and it is never collected again.
#[tauri::command]
pub async fn exclude_git_repository(
    state: State<'_, AppState>,
    clone_id: String,
) -> Result<GitOverview, CommandError> {
    let id = self::clone_id(&clone_id)?;
    change(&state, move |store| {
        exclude_repository(store, &id, Utc::now())?;
        Ok(())
    })
    .await
}

/// Forgets a repository (and its commits, as for exclude); it is collected again if found
/// again. A missing or unreadable folder without a clone only loses its status row.
#[tauri::command]
pub async fn forget_git_repository(
    state: State<'_, AppState>,
    path: String,
    clone_id: Option<String>,
) -> Result<GitOverview, CommandError> {
    let id = clone_id.as_deref().map(self::clone_id).transpose()?;
    change(&state, move |store| {
        if let Some(id) = id {
            forget_repository(store, &id, Utc::now())?;
        }
        store.remove_git_repository_status(&path)?;
        Ok(())
    })
    .await
}

/// Adds an email address of yours.
#[tauri::command]
pub async fn add_git_identity(
    state: State<'_, AppState>,
    email: String,
) -> Result<GitOverview, CommandError> {
    let email = self::email(&email)?;
    change(&state, move |store| {
        store.add_git_identities(&[(email, IdentitySource::Manual)], Utc::now())?;
        Ok(())
    })
    .await
}

/// Adds both GitHub no-reply addresses for your account (id and login are on your
/// GitHub profile; no GitHub API is called).
#[tauri::command]
pub async fn add_github_noreply_identity(
    state: State<'_, AppState>,
    user_id: u64,
    login: String,
) -> Result<GitOverview, CommandError> {
    let emails = github_noreply_emails(user_id, &login).map_err(|_| {
        CommandError::InvalidInput("enter your GitHub login without spaces or @".to_owned())
    })?;
    change(&state, move |store| {
        let identities: Vec<_> = emails
            .into_iter()
            .map(|email| (email, IdentitySource::GitHubNoReply))
            .collect();
        store.add_git_identities(&identities, Utc::now())?;
        Ok(())
    })
    .await
}

/// Switches an address on or off. Off stops future collection; stored commits stay.
#[tauri::command]
pub async fn set_git_identity_enabled(
    state: State<'_, AppState>,
    email: String,
    enabled: bool,
) -> Result<GitOverview, CommandError> {
    let email = self::email(&email)?;
    change(&state, move |store| {
        store.set_git_identity_enabled(&email, enabled, Utc::now())?;
        Ok(())
    })
    .await
}

/// Removes an address you added. Discovered addresses can only be switched off.
#[tauri::command]
pub async fn remove_git_identity(
    state: State<'_, AppState>,
    email: String,
) -> Result<GitOverview, CommandError> {
    let email = self::email(&email)?;
    change(&state, move |store| {
        store.remove_git_identity(&email, Utc::now())?;
        Ok(())
    })
    .await
}

/// Sync Now: discovers repositories and collects your new commits. Works whether or not
/// tracking is running.
#[tauri::command]
pub async fn sync_git_now(state: State<'_, AppState>) -> Result<GitSyncSummary, CommandError> {
    let db = state.db_path.clone();
    let lock = state.git_sync.clone();
    blocking(move || {
        let Ok(_guard) = lock.try_lock() else {
            return Err(CommandError::InvalidInput(
                "a Git sync is already running".to_owned(),
            ));
        };
        let git = locate_git();
        let Ok(found) = &git else {
            return Err(CommandError::InvalidInput(git.err().unwrap_or_default()));
        };
        let mut store = open(&db)?;
        let report = sync_local_git(&mut store, found, &ScanOptions::default(), Utc::now())
            .map_err(|err| match err {
                worklog_git::SyncError::Store(store) => CommandError::from(store),
                other => CommandError::Internal(other.to_string()),
            })?;
        tracing::info!(
            status = %report.status,
            repositories = report.repositories.len(),
            commits = report.commits_found,
            added = report.revisions_added,
            "git sync finished"
        );
        Ok(GitSyncSummary {
            status: report.status.to_string(),
            repositories: report.repositories.len(),
            failed: report
                .repositories
                .iter()
                .filter(|r| r.error_code.is_some())
                .count(),
            commits_found: report.commits_found,
            revisions_added: report.revisions_added,
            scan_truncated: report.scan_truncated,
            missing_roots: report.missing_roots,
            overview: overview(&store, &git)?,
        })
    })
    .await
}
