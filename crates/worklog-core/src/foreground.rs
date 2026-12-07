//! Raw OS observations. These are transient and never persisted as-is: they pass through
//! the [`crate::PrivacyPolicy`] first.

use std::path::PathBuf;

/// Identity of the process owning the foreground window. Only `pid` is guaranteed; the
/// name and path are best effort (access can be denied for protected or elevated
/// processes, or the process may already have exited).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessInfo {
    /// Process id.
    pub pid: u32,
    /// Executable file name, e.g. `Code.exe`.
    pub name: Option<String>,
    /// Full executable path.
    pub executable_path: Option<PathBuf>,
}

/// One sample of the foreground window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForegroundWindow {
    /// Owning process.
    pub process: ProcessInfo,
    /// Window title; `None` when empty or unreadable.
    pub title: Option<String>,
}
