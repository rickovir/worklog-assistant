//! When the main window goes to the tray (ADR-0023). Pure: no Tauri types.

/// What the rules need to know about the app and its window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HideContext {
    /// The tray icon was created, so the window can be brought back.
    pub tray_ready: bool,
    /// The app is ending.
    pub quitting: bool,
}

impl HideContext {
    /// Whether the window may be hidden at all.
    const fn can_hide(self) -> bool {
        self.tray_ready && !self.quitting
    }

    /// Whether to hide the window after a resize event. Tauri reports no minimize event,
    /// and hiding can itself cause resize events, so both states of the window count.
    pub const fn hide_on_resize(self, minimized: bool, visible: bool) -> bool {
        self.can_hide() && minimized && visible
    }

    /// Whether X hides the window. Otherwise it closes, which ends the app.
    pub const fn hide_on_close(self) -> bool {
        self.can_hide()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const READY: HideContext = HideContext {
        tray_ready: true,
        quitting: false,
    };

    #[test]
    fn minimizing_and_closing_hide() {
        assert!(READY.hide_on_resize(true, true));
        assert!(READY.hide_on_close());
    }

    #[test]
    fn an_ordinary_resize_or_a_hidden_window_changes_nothing() {
        assert!(!READY.hide_on_resize(false, true));
        assert!(!READY.hide_on_resize(true, false));
        assert!(!READY.hide_on_resize(false, false));
    }

    #[test]
    fn without_a_tray_icon_or_while_quitting_nothing_hides() {
        for context in [
            HideContext {
                tray_ready: false,
                ..READY
            },
            HideContext {
                quitting: true,
                ..READY
            },
        ] {
            assert!(!context.hide_on_resize(true, true), "{context:?}");
            assert!(!context.hide_on_close(), "{context:?}");
        }
    }
}
