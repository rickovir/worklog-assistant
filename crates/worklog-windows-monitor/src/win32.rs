//! Win32 calls. Every `unsafe` block is minimal and documents why it is sound.

use std::ffi::OsString;
use std::mem::size_of;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::ptr;

use chrono::{DateTime, TimeDelta, Utc};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, HWND};
use windows_sys::Win32::System::RemoteDesktop::{
    WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTS_SESSIONSTATE_LOCK, WTSFreeMemory,
    WTSINFOEXW, WTSQuerySessionInformationW, WTSSessionInfoEx,
};
use windows_sys::Win32::System::SystemInformation::GetTickCount;
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId,
};
use worklog_core::{
    ForegroundSource, ForegroundWindow, InputStateSource, ProcessInfo, SourceError,
};

use crate::process::process_name_from_path;
use crate::ticks_since;

/// Longest window title read, in UTF-16 units. Longer titles are truncated.
const MAX_TITLE_UNITS: i32 = 2048;
/// Longest executable path read (the Win32 extended-path limit).
const MAX_PATH_UNITS: usize = 32_768;

/// [`ForegroundSource`] backed by `GetForegroundWindow`.
#[derive(Debug, Default, Clone, Copy)]
pub struct WindowsForegroundSource;

impl ForegroundSource for WindowsForegroundSource {
    fn foreground_window(&mut self) -> Result<Option<ForegroundWindow>, SourceError> {
        // SAFETY: no arguments; returns a window handle or null.
        let hwnd = unsafe { GetForegroundWindow() };
        if hwnd.is_null() {
            return Ok(None);
        }
        let mut pid: u32 = 0;
        // SAFETY: `hwnd` came from GetForegroundWindow (a stale handle only makes the call
        // fail), and `pid` is a valid, writable u32.
        let thread_id = unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        if thread_id == 0 || pid == 0 {
            return Ok(None);
        }
        Ok(Some(ForegroundWindow {
            process: process_info(pid),
            title: window_title(hwnd),
        }))
    }
}

fn window_title(hwnd: HWND) -> Option<String> {
    // SAFETY: `hwnd` is a window handle; the call only reads its text length.
    let len = unsafe { GetWindowTextLengthW(hwnd) };
    if len <= 0 {
        return None;
    }
    let capacity = len.saturating_add(1).min(MAX_TITLE_UNITS);
    let mut buffer = vec![0_u16; usize::try_from(capacity).ok()?];
    // SAFETY: `buffer` holds `capacity` u16 units and we pass exactly that capacity, so
    // the call cannot write past the end.
    let copied = unsafe { GetWindowTextW(hwnd, buffer.as_mut_ptr(), capacity) };
    let copied = usize::try_from(copied).ok().filter(|&n| n > 0)?;
    let title = String::from_utf16_lossy(&buffer[..copied.min(buffer.len())]);
    let title = title.trim();
    (!title.is_empty()).then(|| title.to_owned())
}

/// Closes a process handle when dropped.
struct ProcessHandle(HANDLE);

impl Drop for ProcessHandle {
    fn drop(&mut self) {
        // SAFETY: the handle came from a successful OpenProcess and is closed only here.
        unsafe {
            CloseHandle(self.0);
        }
    }
}

/// Best-effort identity of process `pid`. The pid is always kept; name and path are
/// `None` when the process is protected, elevated beyond our rights, or already gone.
#[must_use]
pub fn process_info(pid: u32) -> ProcessInfo {
    let executable_path = executable_path(pid);
    let name = executable_path.as_deref().and_then(process_name_from_path);
    ProcessInfo {
        pid,
        name,
        executable_path,
    }
}

fn executable_path(pid: u32) -> Option<PathBuf> {
    // SAFETY: plain call; a null return signals failure and is checked below.
    let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if raw.is_null() {
        tracing::debug!(pid, "OpenProcess failed; keeping pid only");
        return None;
    }
    let handle = ProcessHandle(raw);
    let mut buffer = vec![0_u16; MAX_PATH_UNITS];
    let mut size = u32::try_from(buffer.len()).ok()?;
    // SAFETY: `handle.0` is an open process handle with query rights; `buffer` has
    // `size` u16 units and `size` is updated to the number written (excluding NUL).
    let ok = unsafe {
        QueryFullProcessImageNameW(handle.0, PROCESS_NAME_WIN32, buffer.as_mut_ptr(), &mut size)
    };
    if ok == 0 {
        tracing::debug!(pid, "QueryFullProcessImageNameW failed; keeping pid only");
        return None;
    }
    let len = usize::try_from(size).ok()?.min(buffer.len());
    Some(PathBuf::from(OsString::from_wide(&buffer[..len])))
}

/// [`InputStateSource`] backed by `GetLastInputInfo` and `WTSQuerySessionInformationW`.
/// Reads only *when* the last input happened, never what it was.
#[derive(Debug, Default, Clone, Copy)]
pub struct WindowsInputSource;

impl InputStateSource for WindowsInputSource {
    fn last_input_at(&mut self, now: DateTime<Utc>) -> Result<DateTime<Utc>, SourceError> {
        let mut info = LASTINPUTINFO {
            cbSize: size_of::<LASTINPUTINFO>() as u32,
            dwTime: 0,
        };
        // SAFETY: `info` is a valid LASTINPUTINFO with `cbSize` set, as the API requires.
        let ok = unsafe { GetLastInputInfo(&mut info) };
        if ok == 0 {
            return Err(SourceError::Os("GetLastInputInfo".into()));
        }
        // SAFETY: no arguments. Same 32-bit tick base as `dwTime`.
        let now_ticks = unsafe { GetTickCount() };
        let idle_ms = ticks_since(now_ticks, info.dwTime);
        Ok(now - TimeDelta::milliseconds(i64::from(idle_ms)))
    }

    fn is_session_locked(&mut self) -> Result<bool, SourceError> {
        let mut buffer: *mut u16 = ptr::null_mut();
        let mut bytes: u32 = 0;
        // SAFETY: out-pointers are valid; on success the API allocates `buffer`, which is
        // released with WTSFreeMemory below.
        let ok = unsafe {
            WTSQuerySessionInformationW(
                WTS_CURRENT_SERVER_HANDLE,
                WTS_CURRENT_SESSION,
                WTSSessionInfoEx,
                &mut buffer,
                &mut bytes,
            )
        };
        if ok == 0 || buffer.is_null() {
            return Err(SourceError::Os("WTSQuerySessionInformationW".into()));
        }
        let result = if usize::try_from(bytes).unwrap_or(0) >= size_of::<WTSINFOEXW>() {
            // SAFETY: the API returned at least size_of::<WTSINFOEXW>() bytes for the
            // WTSSessionInfoEx class; read_unaligned avoids assuming buffer alignment.
            let info = unsafe { ptr::read_unaligned(buffer.cast::<WTSINFOEXW>()) };
            if info.Level == 1 {
                // SAFETY: Level 1 means the union holds WTSINFOEX_LEVEL1_W.
                let flags = unsafe { info.Data.WTSInfoExLevel1.SessionFlags };
                Ok(flags == WTS_SESSIONSTATE_LOCK as i32)
            } else {
                Err(SourceError::Os(
                    "WTSSessionInfoEx returned an unknown level".into(),
                ))
            }
        } else {
            Err(SourceError::Os(
                "WTSSessionInfoEx returned a short buffer".into(),
            ))
        };
        // SAFETY: `buffer` was allocated by WTSQuerySessionInformationW and is freed once.
        unsafe { WTSFreeMemory(buffer.cast()) };
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_process_is_identified_by_path_and_name() {
        let info = process_info(std::process::id());
        let path = info
            .executable_path
            .expect("own executable path is readable");
        assert!(path.is_absolute());
        let name = info.name.expect("own process name is readable");
        assert!(name.to_lowercase().ends_with(".exe"), "{name}");
    }

    #[test]
    fn unknown_process_keeps_pid_without_failing() {
        // PIDs are multiples of 4 on Windows; this one is never valid.
        let info = process_info(u32::MAX - 2);
        assert_eq!(info.pid, u32::MAX - 2);
        assert_eq!(info.name, None);
        assert_eq!(info.executable_path, None);
    }

    #[test]
    fn foreground_query_does_not_fail() {
        // In a headless session there may be no foreground window; both are fine.
        let window = WindowsForegroundSource
            .foreground_window()
            .expect("foreground query");
        if let Some(window) = window {
            assert_ne!(window.process.pid, 0);
        }
    }

    #[test]
    fn last_input_is_not_in_the_future() {
        let now = Utc::now();
        let last = WindowsInputSource
            .last_input_at(now)
            .expect("GetLastInputInfo");
        assert!(last <= now);
    }

    #[test]
    fn lock_state_is_readable() {
        WindowsInputSource.is_session_locked().expect("lock state");
    }
}
