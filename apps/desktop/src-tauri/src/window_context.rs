//! Window context commands (ADR-0017): which repository and project each activity of a
//! day points at, from its process name and window title only, with the reason when it
//! could not be decided. Read-time interpretation; the only write is your manual
//! assignment of an activity, which never changes the activity itself.

use chrono::{DateTime, Local, Utc};
use serde::Serialize;
use tauri::State;
use worklog_core::{ActivityId, TitleState, local_day_bounds};
use worklog_evidence::{
    AmbiguityReason, ContextBasis, ContextResolution, MatchStrength, ProjectId, UnresolvedReason,
};
use worklog_storage::{OpenMode, ResolvedActivity, SqliteStore, StoreOptions};

use crate::commands::{blocking, open, parse_date};
use crate::error::CommandError;
use crate::projects::repository_label;
use crate::state::AppState;

/// One repository name found in a title.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HitView {
    repository: String,
    matched: String,
    strong: bool,
}

/// One activity and its interpretation.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityContextView {
    activity_id: i64,
    started_at: DateTime<Utc>,
    ended_at: DateTime<Utc>,
    /// Seconds inside the requested day.
    seconds: i64,
    process_name: Option<String>,
    /// The title, only when the privacy policy keeps it.
    window_title: Option<String>,
    title_state: TitleState,
    /// `resolved`, `ambiguous` or `unresolved`.
    status: &'static str,
    project_id: Option<i64>,
    /// Projects involved when ambiguous.
    project_ids: Vec<i64>,
    /// The one repository named in the title.
    repository: Option<String>,
    /// `manual`, `repository`, `folderAlias` or `titleKeyword` when resolved.
    basis: Option<&'static str>,
    /// Why, in words.
    explanation: String,
    hits: Vec<HitView>,
}

/// A day of activity with interpretations.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowContextDay {
    date: String,
    activities: Vec<ActivityContextView>,
    resolved_seconds: i64,
    ambiguous_seconds: i64,
    unresolved_seconds: i64,
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn view(
    resolved: ResolvedActivity,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> ActivityContextView {
    let ResolvedActivity { activity, context } = resolved;
    let clipped_start = activity.started_at.max(start);
    let clipped_end = activity.ended_at.min(end);
    let seconds = (clipped_end - clipped_start).num_seconds().max(0);
    let hits = context
        .hits
        .iter()
        .map(|hit| HitView {
            repository: repository_label(&hit.repository),
            matched: hit.matched.clone(),
            strong: hit.strength == MatchStrength::Strong,
        })
        .collect();
    let (status, project_id, project_ids, basis, explanation) = match context.resolution {
        ContextResolution::Resolved { project, basis } => {
            let (tag, text) = match basis {
                ContextBasis::ManualAssignment => ("manual", "Assigned by you.".to_owned()),
                ContextBasis::Repository {
                    repository,
                    matched,
                } => (
                    "repository",
                    format!(
                        "The title names {} (\u{201c}{matched}\u{201d}), which is in this project.",
                        repository_label(&repository)
                    ),
                ),
                ContextBasis::FolderAlias { repository, alias } => (
                    "folderAlias",
                    format!(
                        "The title names {}, whose clone is in folder \u{201c}{alias}\u{201d}, a folder alias of this project.",
                        repository_label(&repository)
                    ),
                ),
                ContextBasis::TitleKeyword { keyword } => (
                    "titleKeyword",
                    format!("The title contains the keyword \u{201c}{keyword}\u{201d}."),
                ),
            };
            ("resolved", Some(project.0), Vec::new(), Some(tag), text)
        }
        ContextResolution::Ambiguous { projects, reason } => {
            let text = match reason {
                AmbiguityReason::SeveralRepositories { repositories } => format!(
                    "The title names {}: {}. Nothing is chosen for you.",
                    plural(repositories.len(), "repository", "repositories"),
                    repositories
                        .iter()
                        .map(repository_label)
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                AmbiguityReason::SeveralProjects => format!(
                    "Rules of {} match this title. Nothing is chosen for you.",
                    plural(projects.len(), "project", "projects")
                ),
            };
            ("ambiguous", None, ids(projects), None, text)
        }
        ContextResolution::Unresolved { reason } => {
            let text = match reason {
                UnresolvedReason::Excluded => {
                    "A privacy rule excludes this application, so nothing about it is used."
                        .to_owned()
                }
                UnresolvedReason::TitleRedacted => {
                    "The window title is not kept (privacy setting), so it cannot be matched."
                        .to_owned()
                }
                UnresolvedReason::NoTitle => {
                    "The window had no title; the application name alone never decides a project."
                        .to_owned()
                }
                UnresolvedReason::RepositoryNotInProject { repository, .. } => format!(
                    "The title names {}, which is not assigned to a project.",
                    repository_label(&repository)
                ),
                UnresolvedReason::WeakMatchOnly { hits } => format!(
                    "Only short or common names matched ({}); they never decide a project.",
                    hits.iter()
                        .map(|h| format!("\u{201c}{}\u{201d}", h.matched))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                UnresolvedReason::NoMatch => {
                    "No known repository name or title keyword is in the title.".to_owned()
                }
            };
            ("unresolved", None, Vec::new(), None, text)
        }
    };
    ActivityContextView {
        activity_id: activity.id.0,
        started_at: activity.started_at,
        ended_at: activity.ended_at,
        seconds,
        process_name: activity.details.process_name,
        window_title: activity.details.window_title,
        title_state: activity.details.title_state,
        status,
        project_id,
        project_ids,
        repository: context.repository.as_ref().map(repository_label),
        basis,
        explanation,
        hits,
    }
}

fn ids(projects: impl IntoIterator<Item = ProjectId>) -> Vec<i64> {
    projects.into_iter().map(|p| p.0).collect()
}

fn day_view(store: &SqliteStore, date: &str) -> Result<WindowContextDay, CommandError> {
    let parsed = parse_date(date)?;
    let day = local_day_bounds(parsed, &Local)
        .map_err(|err| CommandError::InvalidInput(err.to_string()))?;
    let activities: Vec<ActivityContextView> = store
        .resolve_window_activities(day.start, day.end)?
        .into_iter()
        .map(|resolved| view(resolved, day.start, day.end))
        .collect();
    let total = |status: &str| -> i64 {
        activities
            .iter()
            .filter(|a| a.status == status)
            .map(|a| a.seconds)
            .sum()
    };
    Ok(WindowContextDay {
        date: date.to_owned(),
        resolved_seconds: total("resolved"),
        ambiguous_seconds: total("ambiguous"),
        unresolved_seconds: total("unresolved"),
        activities,
    })
}

/// Activities of one local day (`YYYY-MM-DD`) with their project interpretation.
/// Read-only.
#[tauri::command]
pub async fn get_window_context(
    state: State<'_, AppState>,
    date: String,
) -> Result<WindowContextDay, CommandError> {
    let db = state.db_path.clone();
    blocking(move || {
        let store = SqliteStore::open(&db, OpenMode::ReadOnly, StoreOptions::default())?;
        day_view(&store, &date)
    })
    .await
}

/// Assigns an activity to a project by hand (`project_id`), or removes the assignment
/// (`None`). Returns the day again.
#[tauri::command]
pub async fn set_activity_project(
    state: State<'_, AppState>,
    date: String,
    activity_id: i64,
    project_id: Option<i64>,
) -> Result<WindowContextDay, CommandError> {
    let db = state.db_path.clone();
    blocking(move || {
        let mut store = open(&db)?;
        let activity = ActivityId(activity_id);
        match project_id {
            Some(project) => {
                store.set_activity_project(activity, ProjectId(project), Utc::now())?
            }
            None => store.clear_activity_project(activity)?,
        }
        day_view(&store, &date)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_invalid_date_is_refused_before_anything_is_read() {
        let store = SqliteStore::open_in_memory().unwrap();
        assert!(matches!(
            day_view(&store, "2026-13-40"),
            Err(CommandError::InvalidInput(_))
        ));
    }

    #[test]
    fn an_empty_day_has_no_activity() {
        let store = SqliteStore::open_in_memory().unwrap();
        let day = day_view(&store, "2026-12-08").unwrap();
        assert!(day.activities.is_empty());
        assert_eq!(
            day.resolved_seconds + day.ambiguous_seconds + day.unresolved_seconds,
            0
        );
    }
}
