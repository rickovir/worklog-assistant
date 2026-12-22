//! When the main window goes to the tray (ADR-0023). Pure: no Tauri types.

/// What the rules need to know about the app and its window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HideContext {
    /// The tray icon was created, so the window can be brought back.
    pub tray_ready: bool,
    /// The app is ending.
    pub quitting: bool,
    /// The window is being brought back: for a moment it is visible and still minimized.
    pub opening: bool,
}

impl HideContext {
    /// Whether the window may be hidden at all.
    const fn can_hide(self) -> bool {
        self.tray_ready && !self.quitting
    }

    /// Whether to hide the window after a resize event. Tauri reports no minimize event,
    /// and hiding can itself cause resize events, so both states of the window count.
    pub const fn hide_on_resize(self, minimized: bool, visible: bool) -> bool {
        self.can_hide() && !self.opening && minimized && visible
    }

    /// Whether X hides the window. Otherwise it closes, which ends the app.
    pub const fn hide_on_close(self) -> bool {
        self.can_hide()
    }
}

/// The message after the first hide, in this run of the app.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Hint {
    /// To be shown after the next hide, unless it was confirmed in an earlier run.
    #[default]
    Due,
    /// Being prepared or on screen.
    Open,
    /// Confirmed, now or in an earlier run.
    Done,
}

impl Hint {
    /// Call after a hide. Whether to show the message now; if so, [`Self::finish`] must
    /// follow.
    pub fn begin(&mut self) -> bool {
        let due = *self == Self::Due;
        if due {
            *self = Self::Open;
        }
        due
    }

    /// The message is gone, or was not needed. Unless `confirmed`, it comes again.
    pub fn finish(&mut self, confirmed: bool) {
        *self = if confirmed { Self::Done } else { Self::Due };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const READY: HideContext = HideContext {
        tray_ready: true,
        quitting: false,
        opening: false,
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
    fn opening_the_window_does_not_hide_it_again() {
        let opening = HideContext {
            opening: true,
            ..READY
        };
        assert!(!opening.hide_on_resize(true, true));
    }

    #[test]
    fn the_message_is_never_open_twice_and_ends_with_ok() {
        let mut hint = Hint::default();
        assert!(hint.begin());
        assert!(!hint.begin(), "already open");
        hint.finish(false);
        assert!(hint.begin(), "closed without OK");
        hint.finish(true);
        assert!(!hint.begin(), "confirmed");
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
