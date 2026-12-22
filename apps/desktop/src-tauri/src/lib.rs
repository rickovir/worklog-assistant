//! Worklog Assistant desktop shell: wires the workspace crates into Tauri.
//!
//! Startup recovers sessions abandoned by a crash (never resuming them) and spawns the
//! tracker thread in the stopped state. Tracking starts only from the `start_tracking`
//! command or the tray menu. Minimizing and closing the window hide it in the tray. On exit,
//! a running session is finished as `interrupted`.

mod categories;
mod commands;
mod drafting;
mod error;
mod git;
mod github;
mod gitlab;
mod hiding;
mod jira;
mod posting;
mod projects;
mod review;
mod state;
mod tray;
mod tray_state;
mod window;
mod window_context;

use std::sync::{Arc, Mutex};

use chrono::Utc;
use tauri::{App, AppHandle, Emitter, Manager, RunEvent};
use worklog_core::{SystemClock, TrackerConfig};
use worklog_storage::{OpenMode, SqliteStore, StoreOptions};
use worklog_tracker::{Engine, Tracker, TrackerEvent, recover_interrupted_sessions};
use worklog_windows_monitor::{WindowsForegroundSource, WindowsInputSource};

use crate::state::AppState;
use crate::tray_state::TrayState;
use crate::window::MainWindow;

/// Event carrying the new [`worklog_tracker::TrackerStatus`].
pub const EVENT_ACTIVITY_CHANGED: &str = "tracking://activity-changed";
/// Event emitted when the session was closed by another instance.
pub const EVENT_SESSION_LOST: &str = "tracking://session-lost";
/// Event carrying a non-fatal tracker error message.
pub const EVENT_ERROR: &str = "tracking://error";

const DATABASE_FILE: &str = "worklog.db";

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    init_logging();
    let app = tauri::Builder::default()
        // First, so a second start ends before anything else runs, above all `setup`, which
        // opens the database.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            window::open(app);
        }))
        .plugin(tauri_plugin_dialog::init())
        .manage(MainWindow::default())
        .on_window_event(window::on_event)
        .setup(setup)
        .invoke_handler(tauri::generate_handler![
            commands::start_tracking,
            commands::stop_tracking,
            commands::get_status,
            commands::list_sessions,
            commands::get_session_timeline,
            commands::get_daily_dashboard,
            commands::export_json,
            commands::take_recovered_sessions,
            commands::get_privacy_settings,
            commands::set_title_mode,
            commands::add_privacy_rule,
            commands::set_privacy_rule_enabled,
            commands::delete_privacy_rule,
            git::get_git_overview,
            git::choose_git_folder,
            git::add_git_scan_root,
            git::remove_git_scan_root,
            git::add_git_repository,
            git::remove_git_repository,
            git::exclude_git_repository,
            git::forget_git_repository,
            git::add_git_identity,
            git::add_github_noreply_identity,
            git::set_git_identity_enabled,
            git::remove_git_identity,
            git::sync_git_now,
            github::get_github_overview,
            github::add_github_connection,
            github::replace_github_token,
            github::remove_github_connection,
            github::list_github_repositories,
            github::set_github_repository_selected,
            github::check_github_access,
            github::sync_github_now,
            gitlab::get_gitlab_overview,
            gitlab::add_gitlab_connection,
            gitlab::replace_gitlab_token,
            gitlab::remove_gitlab_connection,
            gitlab::list_gitlab_projects,
            gitlab::set_gitlab_project_selected,
            gitlab::check_gitlab_access,
            gitlab::sync_gitlab_now,
            jira::get_jira_overview,
            jira::add_jira_connection,
            jira::replace_jira_token,
            jira::remove_jira_connection,
            jira::check_jira_access,
            jira::list_jira_tickets,
            jira::set_jira_query,
            drafting::get_claude_overview,
            drafting::set_claude_settings,
            drafting::prepare_worklog_draft,
            drafting::set_draft_titles,
            drafting::draft_with_claude,
            drafting::cancel_claude_draft,
            drafting::draft_without_claude,
            drafting::assign_draft_entries,
            drafting::close_worklog_draft,
            posting::get_worklog_marks,
            posting::find_logged_time,
            posting::post_worklogs,
            posting::stop_posting,
            posting::check_worklog,
            posting::remove_worklog,
            projects::get_project_overview,
            projects::create_project,
            projects::update_project,
            projects::set_project_archived,
            projects::delete_project,
            projects::assign_project_repository,
            projects::unassign_project_repository,
            projects::add_project_alias,
            projects::remove_project_alias,
            window_context::get_window_context,
            window_context::set_activity_project,
            categories::get_category_rules,
            categories::add_category_rule,
            categories::set_category_rule_enabled,
            categories::set_category_rule_category,
            categories::remove_category_rule,
            categories::add_starter_category_rules,
            review::get_day_review,
            review::accept_suggestion,
            review::reject_suggestion,
            review::delete_allocation,
            review::edit_allocation,
            review::split_allocation,
            review::merge_allocations,
            review::approve_allocations,
            review::reopen_allocation,
            review::reject_allocation,
            review::allocation_history,
            review::allocate_time,
            review::add_unobserved_time,
        ])
        .build(tauri::generate_context!())
        .expect("tauri application failed to build");

    app.run(|handle, event| match event {
        // Nothing prevents an exit once it is requested.
        RunEvent::ExitRequested { .. } => window::set_quitting(handle),
        RunEvent::Exit => {
            // The end of the Windows session comes here without a request.
            window::set_quitting(handle);
            if let Some(state) = handle.try_state::<AppState>() {
                state.tracker.shutdown();
            }
        }
        _ => {}
    });
}

fn setup(app: &mut App) -> Result<(), Box<dyn std::error::Error>> {
    let data_dir = app.path().app_data_dir()?;
    std::fs::create_dir_all(&data_dir)?;
    let db_path = data_dir.join(DATABASE_FILE);
    tracing::info!(path = %db_path.display(), "opening database");

    // This connection migrates the schema, runs recovery, then belongs to the tracker.
    let mut store = SqliteStore::open(
        &db_path,
        OpenMode::ReadWriteMigrate,
        StoreOptions::default(),
    )?;
    let recovered = recover_interrupted_sessions(&mut store, Utc::now())?;
    let interrupted = store.mark_interrupted_jira_worklogs(Utc::now())?;
    if interrupted > 0 {
        tracing::warn!(
            interrupted,
            "worklogs were being sent when the app last closed"
        );
    }

    let config = TrackerConfig::default();
    config.validate()?;
    let handle = app.handle().clone();
    let tracker = Tracker::spawn(
        Engine::new(store, config),
        config.poll_interval,
        WindowsForegroundSource,
        WindowsInputSource,
        SystemClock,
        move |event| emit(&handle, event),
    );

    let tray_state = TrayState::from(&tracker.status());

    app.manage(AppState {
        tracker: Arc::new(tracker),
        config,
        db_path,
        recovered: Mutex::new(recovered),
        git_sync: Arc::new(Mutex::new(())),
        github_sync: Arc::new(Mutex::new(())),
        gitlab_sync: Arc::new(Mutex::new(())),
        drafting: Arc::default(),
    });
    if let Err(err) = tray::create(app, tray_state) {
        tracing::error!(error = %err, "could not create the tray icon; running without it");
    }
    Ok(())
}

/// The tracker's listener. It runs on the tracker thread, which must never wait for the main
/// thread (see [`tray`]), so it only posts work.
fn emit(handle: &AppHandle, event: TrackerEvent) {
    let result = match event {
        TrackerEvent::StatusChanged(status) => {
            tray::post_state(handle, TrayState::from(&status));
            handle.emit(EVENT_ACTIVITY_CHANGED, status)
        }
        TrackerEvent::SessionLost => handle.emit(EVENT_SESSION_LOST, ()),
        TrackerEvent::Error(message) => handle.emit(EVENT_ERROR, message),
    };
    if let Err(err) = result {
        tracing::warn!(error = %err, "could not emit tracker event");
    }
}

fn init_logging() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    // Fails only if a subscriber is already installed, which is harmless.
    let _ = tracing_subscriber::fmt().with_env_filter(filter).try_init();
}
