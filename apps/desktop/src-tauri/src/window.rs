//! Bringing the main window to the front (ADR-0023).

use tauri::{AppHandle, Manager};

/// Label of the only window.
pub const MAIN_WINDOW: &str = "main";

/// Shows the main window and brings it to the front. Does not wait for the main thread, so
/// it can be called from any thread.
///
/// The order matters: in tao 0.38, `unminimize` before `show` would show the window, hide it
/// and show it again.
pub fn open(app: &AppHandle) {
    let Some(window) = app.get_webview_window(MAIN_WINDOW) else {
        tracing::warn!("there is no main window to open");
        return;
    };
    let result = window
        .show()
        .and_then(|()| window.unminimize())
        .and_then(|()| window.set_focus());
    if let Err(err) = result {
        tracing::warn!(error = %err, "could not open the main window");
    }
}
