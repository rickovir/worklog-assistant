//! The tray icon and its menu (ADR-0023). What they say comes from [`TrayState`].
//!
//! **The tracker thread must never wait for the main thread.** Tauri's tray and menu setters,
//! called from another thread, wait until the main thread has run them, and on exit the main
//! thread waits for the tracker thread. So the tracker's listener only calls [`post_state`],
//! which posts the work and returns. Everything else here that uses a setter runs on the
//! main thread.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use chrono::Local;
use tauri::image::Image;
use tauri::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{App, AppHandle, Emitter, Manager, Wry, include_image};
use tauri_plugin_dialog::{
    DialogExt, MessageDialogButtons, MessageDialogKind, MessageDialogResult,
};

use crate::EVENT_ERROR;
use crate::error::CommandError;
use crate::state::AppState;
use crate::tray_state::{APP_NAME, TrayState};
use crate::window;

const TRAY_ID: &str = "main";

const MENU_STATUS: &str = "tray-status";
const MENU_OPEN: &str = "tray-open";
const MENU_TOGGLE: &str = "tray-toggle";
const MENU_QUIT: &str = "tray-quit";

const ICON_STOPPED: Image<'_> = include_image!("icons/tray/stopped.png");
const ICON_TRACKING: Image<'_> = include_image!("icons/tray/tracking.png");

const KEEP_RUNNING: &str = "Keep running";
const QUIT_ANYWAY: &str = "Quit anyway";
const QUIT_QUESTION: &str = "Worklogs are being posted, checked or removed in Jira right now.\
                             \n\nIf you quit now, the app may not learn what Jira did. You \
                             would then have to use Check in Jira before logging that time \
                             again.";

/// Managed state of the tray; exists only if the icon was created. It does not hold the icon
/// itself: Tauri removes the icon on exit by dropping its last reference.
struct Tray {
    status_line: MenuItem<Wry>,
    toggle: MenuItem<Wry>,
    shown: Mutex<Shown>,
    /// The question before quitting is open.
    asking: AtomicBool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Shown {
    /// What the menu says, and so what its Start or Stop item does.
    state: TrayState,
    /// The icon and tooltip say the same. If not, the next status tries again.
    complete: bool,
}

impl Tray {
    fn shown(&self) -> MutexGuard<'_, Shown> {
        self.shown.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

const fn icon(state: TrayState) -> Image<'static> {
    if state.is_tracking() {
        ICON_TRACKING
    } else {
        ICON_STOPPED
    }
}

/// Creates the icon and its menu. Call it on the main thread.
///
/// # Errors
///
/// When the menu or the icon cannot be created. The app works without them.
pub fn create(app: &App, state: TrayState) -> tauri::Result<()> {
    let status_line = MenuItem::with_id(
        app,
        MENU_STATUS,
        state.status_line(&Local),
        false,
        None::<&str>,
    )?;
    let open = MenuItem::with_id(
        app,
        MENU_OPEN,
        format!("Open {APP_NAME}"),
        true,
        None::<&str>,
    )?;
    let toggle = MenuItem::with_id(app, MENU_TOGGLE, state.toggle_label(), true, None::<&str>)?;
    let quit = MenuItem::with_id(app, MENU_QUIT, "Quit", true, None::<&str>)?;
    let menu = Menu::with_items(
        app,
        &[
            &status_line,
            &PredefinedMenuItem::separator(app)?,
            &open,
            &toggle,
            &PredefinedMenuItem::separator(app)?,
            &quit,
        ],
    )?;
    TrayIconBuilder::with_id(TRAY_ID)
        .icon(icon(state))
        .tooltip(state.tooltip(&Local))
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(on_menu)
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                window::open(tray.app_handle());
            }
        })
        .build(app)?;
    app.manage(Tray {
        status_line,
        toggle,
        shown: Mutex::new(Shown {
            state,
            complete: true,
        }),
        asking: AtomicBool::new(false),
    });
    Ok(())
}

/// Whether the icon was created, so a hidden window can be brought back.
pub fn is_ready(app: &AppHandle) -> bool {
    app.try_state::<Tray>().is_some()
}

/// Lets the main thread show `state` later and returns at once, so the tracker thread can
/// call it (see the module documentation).
pub fn post_state(app: &AppHandle, state: TrayState) {
    let target = app.clone();
    if let Err(err) = app.run_on_main_thread(move || show_state(&target, state)) {
        tracing::warn!(error = %err, "could not pass the status to the tray");
    }
}

/// Runs on the main thread, where the setters do not wait.
fn show_state(app: &AppHandle, state: TrayState) {
    let Some(tray) = app.try_state::<Tray>() else {
        return;
    };
    // The status also changes with every switch of application, which the tray does not show.
    let wanted = Shown {
        state,
        complete: true,
    };
    if *tray.shown() == wanted {
        return;
    }
    let result = set_menu(&tray, state).and_then(|()| {
        *tray.shown() = Shown {
            state,
            complete: false,
        };
        set_icon(app, state)
    });
    match result {
        Ok(()) => *tray.shown() = wanted,
        Err(err) => tracing::warn!(error = %err, "could not update the tray"),
    }
}

fn set_menu(tray: &Tray, state: TrayState) -> tauri::Result<()> {
    tray.status_line.set_text(state.status_line(&Local))?;
    tray.toggle.set_text(state.toggle_label())
}

fn set_icon(app: &AppHandle, state: TrayState) -> tauri::Result<()> {
    let Some(tray_icon) = app.tray_by_id(TRAY_ID) else {
        return Ok(());
    };
    tray_icon.set_icon(Some(icon(state)))?;
    tray_icon.set_tooltip(Some(state.tooltip(&Local)))
}

fn on_menu(app: &AppHandle, event: MenuEvent) {
    match event.id().as_ref() {
        MENU_OPEN => window::open(app),
        MENU_TOGGLE => toggle_tracking(app),
        MENU_QUIT => quit(app),
        _ => {}
    }
}

/// Does what the menu item says. Starting and stopping wait for the tracker and the
/// database, so they run on a worker thread; the tracker's event then updates the tray.
fn toggle_tracking(app: &AppHandle) {
    let (Some(tray), Some(state)) = (app.try_state::<Tray>(), app.try_state::<AppState>()) else {
        return;
    };
    let stop = tray.shown().state.is_tracking();
    let tracker = state.tracker.clone();
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (result, action) = if stop {
            (tracker.stop(), "stop")
        } else {
            (tracker.start(), "start")
        };
        if let Err(err) = result {
            let message = format!("Could not {action} tracking: {}", CommandError::from(err));
            tracing::warn!(message, "tray command failed");
            window::open(&app);
            if let Err(err) = app.emit(EVENT_ERROR, message) {
                tracing::warn!(error = %err, "could not emit tray error");
            }
        }
    });
}

/// What choosing Quit does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QuitAction {
    Exit,
    Ask,
    /// The question is open already; bring it to the front.
    ShowQuestion,
}

/// A worklog cut off while it is sent becomes `unknown` (ADR-0022), so quitting asks first
/// while `posting`. A running session alone does not ask: it is saved on exit.
const fn quit_action(posting: bool, asking: bool) -> QuitAction {
    match (posting, asking) {
        (false, _) => QuitAction::Exit,
        (true, false) => QuitAction::Ask,
        (true, true) => QuitAction::ShowQuestion,
    }
}

fn quit(app: &AppHandle) {
    let posting = app
        .try_state::<AppState>()
        .is_some_and(|state| state.drafting.is_posting());
    let asking = app
        .try_state::<Tray>()
        .is_some_and(|tray| tray.asking.load(Ordering::SeqCst));
    match quit_action(posting, asking) {
        QuitAction::Exit => app.exit(0),
        QuitAction::Ask => ask_to_quit(app),
        QuitAction::ShowQuestion => window::open(app),
    }
}

/// Opens the window with a question over it, and returns without waiting for the answer.
fn ask_to_quit(app: &AppHandle) {
    set_asking(app, true);
    window::open(app);
    // The first button is the default one, so Enter keeps the app running.
    let mut dialog = app
        .dialog()
        .message(QUIT_QUESTION)
        .title(APP_NAME)
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::OkCancelCustom(
            KEEP_RUNNING.to_owned(),
            QUIT_ANYWAY.to_owned(),
        ));
    if let Some(window) = app.get_webview_window(window::MAIN_WINDOW) {
        dialog = dialog.parent(&window);
    }
    let app = app.clone();
    dialog.show_with_result(move |answer| {
        set_asking(&app, false);
        if confirms_quit(&answer) {
            app.exit(0);
        }
    });
}

/// Only the button itself quits. Closing the question with Esc or X does not.
fn confirms_quit(answer: &MessageDialogResult) -> bool {
    matches!(answer, MessageDialogResult::Custom(label) if label == QUIT_ANYWAY)
}

fn set_asking(app: &AppHandle, asking: bool) {
    if let Some(tray) = app.try_state::<Tray>() {
        tray.asking.store(asking, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use chrono::Utc;

    use super::*;

    #[test]
    fn quitting_asks_only_while_posting() {
        assert_eq!(quit_action(false, false), QuitAction::Exit);
        assert_eq!(quit_action(true, false), QuitAction::Ask);
    }

    #[test]
    fn a_second_quit_does_not_ask_twice() {
        assert_eq!(quit_action(true, true), QuitAction::ShowQuestion);
        // Posting ended while the question was open.
        assert_eq!(quit_action(false, true), QuitAction::Exit);
    }

    #[test]
    fn only_the_quit_button_confirms() {
        assert!(confirms_quit(&MessageDialogResult::Custom(
            QUIT_ANYWAY.to_owned()
        )));
        for answer in [
            MessageDialogResult::Custom(KEEP_RUNNING.to_owned()),
            MessageDialogResult::Cancel,
            MessageDialogResult::Ok,
            MessageDialogResult::No,
        ] {
            assert!(!confirms_quit(&answer), "{answer:?}");
        }
    }

    #[test]
    fn the_icon_shows_whether_tracking_runs() {
        let stopped = icon(TrayState::Stopped);
        let tracking = icon(TrayState::Tracking { since: Utc::now() });
        assert_ne!(stopped.rgba(), tracking.rgba());
        for image in [stopped, tracking] {
            assert_eq!((image.width(), image.height()), (32, 32));
        }
    }
}
