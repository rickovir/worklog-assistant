//! Claude Code commands (ADR-0022): whether it is installed and signed in, and the path and
//! model to use. Nothing here sends work data or calls a model; drafting comes later.
//!
//! The checks start `claude.exe` (`--version`, `auth status`) on a worker thread. Account
//! details it reports are never read, and no database connection is open while it runs.

use std::path::{Path, PathBuf};

use serde::Serialize;
use tauri::State;
use worklog_drafting::{Claude, ClaudeError, ClaudeLogin, ClaudeModel, ClaudePath};
use worklog_storage::ClaudeSettings;

use crate::commands::{blocking, open};
use crate::error::CommandError;
use crate::state::AppState;

/// The folder Claude Code runs in, beside the database. Always empty.
const WORK_DIR: &str = "claude-work";

/// Whether Claude Code can be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
enum ClaudeState {
    /// Installed and signed in with your subscription.
    Ready,
    SignedOut,
    /// Signed in with an API key or another provider, which drafting never uses.
    OtherLogin,
    NotInstalled,
    /// Found but not usable, or the path in Settings is wrong.
    Unusable,
}

/// Claude Code as found, and your settings for it.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaudeOverview {
    state: ClaudeState,
    /// What to do, unless it is ready.
    message: Option<String>,
    /// The program in use.
    program: Option<String>,
    version: Option<String>,
    /// `pro`, `max`, …, when reported.
    plan: Option<String>,
    /// The path you set; `None` looks for it.
    path: Option<String>,
    model: String,
    default_model: &'static str,
}

fn claude_error(err: ClaudeError) -> CommandError {
    CommandError::InvalidInput(err.to_string())
}

fn work_dir(db: &Path) -> PathBuf {
    db.with_file_name(WORK_DIR)
}

/// Looks for Claude Code and asks how it is signed in.
fn overview(settings: ClaudeSettings, work_dir: &Path) -> ClaudeOverview {
    let found = settings
        .path
        .as_deref()
        .map(ClaudePath::parse)
        .transpose()
        .and_then(|path| Claude::locate(path.as_ref(), work_dir));
    let login = found.as_ref().map_err(Clone::clone).and_then(Claude::login);
    let (state, plan, error) = match login {
        Ok(ClaudeLogin::Subscription { plan }) => (ClaudeState::Ready, plan, None),
        Ok(ClaudeLogin::SignedOut) => {
            (ClaudeState::SignedOut, None, Some(ClaudeError::NotSignedIn))
        }
        Ok(ClaudeLogin::Other) => (
            ClaudeState::OtherLogin,
            None,
            Some(ClaudeError::NotSubscription),
        ),
        Err(err @ (ClaudeError::NotInstalled | ClaudeError::NpmInstall)) => {
            (ClaudeState::NotInstalled, None, Some(err))
        }
        Err(err) => (ClaudeState::Unusable, None, Some(err)),
    };
    let found = found.ok();
    ClaudeOverview {
        state,
        message: error.map(|err| err.to_string()),
        program: found.as_ref().map(|c| c.path().display().to_string()),
        version: found.map(|c| c.version().to_owned()),
        plan,
        path: settings.path,
        model: settings
            .model
            .unwrap_or_else(|| ClaudeModel::DEFAULT.to_owned()),
        default_model: ClaudeModel::DEFAULT,
    }
}

/// Checks what you entered. Empty means the default.
fn entered(path: &str, model: &str) -> Result<ClaudeSettings, CommandError> {
    let path = match path.trim() {
        "" => None,
        text => {
            let path = ClaudePath::parse(text).map_err(claude_error)?;
            if !path.as_path().is_file() {
                return Err(claude_error(ClaudeError::InvalidPath {
                    reason: "there is no such file",
                }));
            }
            Some(path.as_path().display().to_string())
        }
    };
    let model = match model.trim() {
        "" => None,
        text => Some(ClaudeModel::parse(text).map_err(claude_error)?),
    };
    Ok(ClaudeSettings {
        path,
        model: model
            .filter(|model| *model != ClaudeModel::default())
            .map(|model| model.as_str().to_owned()),
    })
}

fn load(db: &Path) -> Result<ClaudeOverview, CommandError> {
    let settings = open(db)?.claude_settings()?;
    Ok(overview(settings, &work_dir(db)))
}

fn save(db: &Path, path: &str, model: &str) -> Result<ClaudeOverview, CommandError> {
    let settings = entered(path, model)?;
    open(db)?.set_claude_settings(&settings)?;
    Ok(overview(settings, &work_dir(db)))
}

/// Looks for Claude Code now, with its version and whether it is signed in.
#[tauri::command]
pub async fn get_claude_overview(
    state: State<'_, AppState>,
) -> Result<ClaudeOverview, CommandError> {
    let db = state.db_path.clone();
    blocking(move || load(&db)).await
}

/// Saves the path and the model, then looks again. Empty text means the default.
#[tauri::command]
pub async fn set_claude_settings(
    state: State<'_, AppState>,
    path: String,
    model: String,
) -> Result<ClaudeOverview, CommandError> {
    let db = state.db_path.clone();
    blocking(move || save(&db, &path, &model)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    // Every test sets a path, so none looks for or starts the real Claude Code.

    struct Fixture {
        dir: tempfile::TempDir,
    }

    impl Fixture {
        fn new() -> Self {
            Self {
                dir: tempfile::tempdir().unwrap(),
            }
        }

        fn db(&self) -> PathBuf {
            self.dir.path().join("w.db")
        }

        /// A `claude.exe` that Windows cannot start.
        fn broken_program(&self) -> String {
            let path = self.dir.path().join("claude.exe");
            std::fs::write(&path, "not a program").unwrap();
            path.display().to_string()
        }
    }

    #[test]
    fn settings_are_checked_before_they_are_stored() {
        let fixture = Fixture::new();
        let program = fixture.broken_program();
        for (path, model) in [
            ("claude.exe", "sonnet"),
            (r"C:\no such folder\claude.exe", "sonnet"),
            (r"C:\Windows\System32\cmd.exe", "sonnet"),
            (program.as_str(), "--dangerously-skip-permissions"),
            (program.as_str(), "sonnet --tools default"),
        ] {
            assert!(
                matches!(
                    save(&fixture.db(), path, model),
                    Err(CommandError::InvalidInput(_))
                ),
                "{path} {model}"
            );
        }
        assert_eq!(
            open(&fixture.db()).unwrap().claude_settings().unwrap(),
            ClaudeSettings::default()
        );
    }

    #[test]
    fn a_program_that_cannot_start_is_shown_with_its_settings() {
        let fixture = Fixture::new();
        let program = fixture.broken_program();
        save(&fixture.db(), &format!(" \"{program}\" "), " opus ").unwrap();
        let json = serde_json::to_value(load(&fixture.db()).unwrap()).unwrap();
        assert_eq!(json["state"], "unusable");
        assert!(json["message"].as_str().unwrap().contains("started"));
        assert_eq!(json["path"], program);
        assert_eq!(json["model"], "opus");
        assert_eq!(json["defaultModel"], "sonnet");
        assert_eq!(json["version"], serde_json::Value::Null);

        std::fs::remove_file(&program).unwrap();
        let json = serde_json::to_value(load(&fixture.db()).unwrap()).unwrap();
        assert_eq!(json["state"], "unusable");
        assert!(json["message"].as_str().unwrap().contains("no such file"));
    }

    #[test]
    fn empty_settings_mean_the_defaults() {
        assert_eq!(entered(" ", "").unwrap(), ClaudeSettings::default());
        assert_eq!(entered("", "sonnet").unwrap(), ClaudeSettings::default());
    }
}
