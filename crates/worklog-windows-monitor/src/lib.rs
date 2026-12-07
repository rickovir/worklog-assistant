//! Win32 implementations of the tracker's OS ports.
//!
//! All Windows-specific code in Worklog Assistant lives in this crate. It reads only:
//! the foreground window handle and title, the owning process id, name and executable
//! path, the time of the last input event (never its content), and the session lock
//! state. It never installs hooks, reads keystrokes or the clipboard, or captures the
//! screen.
//!
//! Known limitation (ADR-0005): Microsoft Store (UWP) apps are hosted by
//! `ApplicationFrameHost.exe`, which is what gets recorded for them in Phase 1.

mod process;

#[cfg(windows)]
mod win32;

pub use process::process_name_from_path;

#[cfg(windows)]
pub use win32::{WindowsForegroundSource, WindowsInputSource, process_info};

/// Milliseconds elapsed between two `GetTickCount` values, correct across the 32-bit
/// wrap-around every ~49.7 days.
#[must_use]
pub const fn ticks_since(now: u32, earlier: u32) -> u32 {
    now.wrapping_sub(earlier)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ticks_since_handles_wraparound() {
        assert_eq!(ticks_since(5_000, 2_000), 3_000);
        assert_eq!(ticks_since(500, u32::MAX - 499), 1_000);
        assert_eq!(ticks_since(7, 7), 0);
    }
}
