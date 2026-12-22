//! Hiding the main window in the tray and bringing it back (ADR-0023). When it hides is
//! decided in [`crate::hiding`].

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use tauri::{AppHandle, Manager, Webview, WebviewWindow, Window, WindowEvent};
use tauri_plugin_dialog::{DialogExt, MessageDialogResult};
use worklog_storage::{OpenMode, SqliteStore, StoreOptions};

use crate::commands;
use crate::error::CommandError;
use crate::hiding::{HideContext, Hint};
use crate::state::AppState;
use crate::tray;
use crate::tray_state::{APP_NAME, TrayState};

/// Label of the only window.
pub const MAIN_WINDOW: &str = "main";

/// Managed state of the main window.
#[derive(Debug, Default)]
pub struct MainWindow {
    /// The app is really ending; a question before quitting does not count.
    quitting: AtomicBool,
    /// [`open`] is at work on the main thread.
    opening: AtomicBool,
    hint: Mutex<Hint>,
}

impl MainWindow {
    fn hint(&self) -> MutexGuard<'_, Hint> {
        self.hint.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// From now on nothing hides, and closing the window is not prevented.
pub fn set_quitting(app: &AppHandle) {
    app.state::<MainWindow>()
        .quitting
        .store(true, Ordering::SeqCst);
}

/// Shows the main window and brings it to the front. Does not wait for the main thread, so
/// it can be called from any thread.
pub fn open(app: &AppHandle) {
    let target = app.clone();
    // One piece of work, so no event of the window is handled between its steps.
    if let Err(err) = app.run_on_main_thread(move || open_now(&target)) {
        tracing::warn!(error = %err, "could not open the main window");
    }
}

/// The order matters: in tao 0.38, `unminimize` before `show` would show the window, hide it
/// and show it again. In between, the window is visible and still minimized, which is
/// exactly what [`on_event`] hides, hence `opening`. The page comes first, so the window
/// never appears without it and `set_focus` finds it.
fn open_now(app: &AppHandle) {
    let Some(window) = app.get_webview_window(MAIN_WINDOW) else {
        tracing::warn!("there is no main window to open");
        return;
    };
    let state = app.state::<MainWindow>();
    state.opening.store(true, Ordering::SeqCst);
    set_page_visible(&window, true);
    let result = window
        .show()
        .and_then(|()| window.unminimize())
        .and_then(|()| window.set_focus());
    state.opening.store(false, Ordering::SeqCst);
    if let Err(err) = result {
        tracing::warn!(error = %err, "could not open the main window");
    }
}

/// Tells the webview whether anyone can see it. Hiding the window alone does not: only this
/// changes the page's `document.visibilityState`, on which it pauses its reloads. Scripts,
/// events and running commands go on.
///
/// Never stops hiding or opening. An error here means that the app is ending; if WebView2
/// itself refuses, Tauri logs that and returns no error.
fn set_page_visible(window: &WebviewWindow, visible: bool) {
    let page: &Webview = window.as_ref();
    let result = if visible { page.show() } else { page.hide() };
    if let Err(err) = result {
        tracing::warn!(error = %err, visible, "could not change the visibility of the page");
    }
}

/// Handles the events of the main window. Tauri calls it on the main thread, where the
/// window's getters do not wait.
pub fn on_event(window: &Window, event: &WindowEvent) {
    if window.label() != MAIN_WINDOW {
        return;
    }
    match event {
        WindowEvent::Resized(_) => match should_hide_on_resize(window) {
            Ok(true) => hide(window),
            Ok(false) => {}
            Err(err) => tracing::warn!(error = %err, "could not read the window's state"),
        },
        WindowEvent::CloseRequested { api, .. } if hide_context(window).hide_on_close() => {
            api.prevent_close();
            hide(window);
        }
        _ => {}
    }
}

fn hide_context(window: &Window) -> HideContext {
    let state = window.state::<MainWindow>();
    HideContext {
        tray_ready: tray::is_ready(window.app_handle()),
        quitting: state.quitting.load(Ordering::SeqCst),
        opening: state.opening.load(Ordering::SeqCst),
    }
}

fn should_hide_on_resize(window: &Window) -> tauri::Result<bool> {
    Ok(hide_context(window).hide_on_resize(window.is_minimized()?, window.is_visible()?))
}

fn hide(window: &Window) {
    if let Err(err) = hide_now(window) {
        tracing::warn!(error = %err, "could not hide the main window");
        return;
    }
    // After the window, so nobody sees it empty and the focus does not come back to it.
    match window.app_handle().get_webview_window(MAIN_WINDOW) {
        Some(window) => set_page_visible(&window, false),
        None => tracing::warn!("there is no page to hide"),
    }
    show_hint_once(window.app_handle());
}

/// tao 0.38 learns that a window was minimized only from its own minimize button and menu,
/// not for example from another program minimizing it. Hiding would then remove the
/// minimized style, and the window would stay at the place off the screen where Windows
/// keeps minimized windows. `minimize` on a minimized window only corrects what tao knows.
fn hide_now(window: &Window) -> tauri::Result<()> {
    if window.is_minimized()? {
        window.minimize()?;
    }
    window.hide()
}

/// After the first hide, says once that the app still runs. Returns at once: the database is
/// read on a worker thread and the message has a thread of its own.
fn show_hint_once(app: &AppHandle) {
    if !app.state::<MainWindow>().hint().begin() {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let Some(state) = app.try_state::<AppState>() else {
            finish_hint(&app, false);
            return;
        };
        if hint_confirmed_before(&state.db_path) {
            finish_hint(&app, true);
            return;
        }
        let message = TrayState::from(&state.tracker.status()).first_hide_message();
        // No parent: the main window is hidden, perhaps off the screen, and a parent could
        // not be used while the message is open, although the message says how to open it.
        let dialog = app.dialog().message(message).title(APP_NAME);
        let app = app.clone();
        dialog.show_with_result(move |answer| {
            // Closing it with Esc or X is not OK; it comes again after the next hide.
            let confirmed = answer == MessageDialogResult::Ok;
            if confirmed {
                save_hint(&app);
            }
            finish_hint(&app, confirmed);
        });
    });
}

fn finish_hint(app: &AppHandle, confirmed: bool) {
    app.state::<MainWindow>().hint().finish(confirmed);
}

/// If the setting cannot be read, the message is shown: twice is better than never.
fn hint_confirmed_before(db: &Path) -> bool {
    read_hint(db).unwrap_or_else(|err| {
        tracing::warn!(error = %err, "could not read whether the tray message was shown");
        false
    })
}

fn read_hint(db: &Path) -> Result<bool, CommandError> {
    let store = SqliteStore::open(db, OpenMode::ReadOnly, StoreOptions::default())?;
    Ok(store.tray_hint_shown()?)
}

fn save_hint(app: &AppHandle) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    if let Err(err) = write_hint(&state.db_path) {
        tracing::warn!(error = %err, "could not save that the tray message was shown");
    }
}

fn write_hint(db: &Path) -> Result<(), CommandError> {
    Ok(commands::open(db)?.set_tray_hint_shown()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_confirmed_message_is_remembered() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("w.db");
        commands::open(&db).unwrap();
        assert!(!hint_confirmed_before(&db));
        write_hint(&db).unwrap();
        assert!(hint_confirmed_before(&db));
    }

    #[test]
    fn an_unreadable_setting_shows_the_message() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("missing").join("w.db");
        assert!(!hint_confirmed_before(&db));
        assert!(write_hint(&db).is_err());
    }
}
