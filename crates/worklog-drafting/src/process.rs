//! Runs one program to its end within limits, together with everything it starts.
//!
//! The same shape as the Git runner (ADR-0013), copied rather than shared, with one
//! addition: the program runs in a Windows job object. It starts suspended and is resumed
//! only once it is in the job, so nothing it starts can be outside. Closing the job ends
//! whatever is left in it, also when this app itself dies.

use std::io::{self, Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

/// How often a running program is looked at.
const POLL: Duration = Duration::from_millis(10);

/// Time and size limits for one run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Limits {
    pub(crate) timeout: Duration,
    pub(crate) max_output_bytes: usize,
}

/// A program that ended by itself. No `Debug`: it holds what the program wrote.
pub(crate) struct Finished {
    /// `None` when Windows reports none.
    pub(crate) code: Option<i32>,
    pub(crate) stdout: Vec<u8>,
}

/// A program that did not.
#[derive(Debug)]
pub(crate) enum Stopped {
    /// It could not be started or watched.
    Io(io::ErrorKind),
    Timeout,
    OutputLimit,
    Cancelled,
}

impl From<io::Error> for Stopped {
    fn from(err: io::Error) -> Self {
        Self::Io(err.kind())
    }
}

/// Starts `command` without a console window, writes `stdin` to it, and waits. Over a
/// limit, or once `cancel` is set, the program and everything it started are ended before
/// this returns. What it writes to stderr is dropped.
pub(crate) fn run(
    mut command: Command,
    stdin: &[u8],
    limits: Limits,
    cancel: &AtomicBool,
) -> Result<Finished, Stopped> {
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let started = Instant::now();
    let mut tree = Tree::start(&mut command)?;

    let over_limit = Arc::new(AtomicBool::new(false));
    let writer = tree.child.stdin.take().map(|mut pipe| {
        let input = stdin.to_vec();
        thread::spawn(move || {
            // A broken pipe means the program stopped reading; its exit code says why.
            let _ = pipe.write_all(&input);
        })
    });
    let reader = tree.child.stdout.take().map(|pipe| {
        let flag = Arc::clone(&over_limit);
        thread::spawn(move || read_capped(pipe, limits.max_output_bytes, &flag))
    });

    let ended = loop {
        if cancel.load(Ordering::Acquire) {
            break Err(Stopped::Cancelled);
        }
        if over_limit.load(Ordering::Acquire) {
            break Err(Stopped::OutputLimit);
        }
        match tree.child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) if started.elapsed() >= limits.timeout => break Err(Stopped::Timeout),
            Ok(None) => thread::sleep(POLL),
            Err(err) => break Err(err.into()),
        }
    };
    // Ends what is left first: a child that outlives the program keeps the pipes open.
    tree.end();
    if let Some(writer) = writer {
        let _ = writer.join();
    }
    let stdout = reader
        .and_then(|handle| handle.join().ok())
        .unwrap_or_default();
    let status = ended?;
    if over_limit.load(Ordering::Acquire) {
        return Err(Stopped::OutputLimit);
    }
    Ok(Finished {
        code: status.code(),
        stdout,
    })
}

/// Reads until the end, or until there is more than `cap`, which sets `over_limit`.
fn read_capped(pipe: impl Read, cap: usize, over_limit: &AtomicBool) -> Vec<u8> {
    let mut kept = Vec::new();
    let limit = u64::try_from(cap).unwrap_or(u64::MAX).saturating_add(1);
    // An error means the pipe broke; the exit code says why.
    let _ = pipe.take(limit).read_to_end(&mut kept);
    if kept.len() > cap {
        over_limit.store(true, Ordering::Release);
    }
    kept
}

/// The program and everything it starts.
struct Tree {
    child: Child,
    #[cfg(windows)]
    job: Option<job::Job>,
}

impl Tree {
    #[cfg(windows)]
    fn start(command: &mut Command) -> io::Result<Self> {
        use std::os::windows::process::CommandExt as _;

        let job = job::Job::new()?;
        command.creation_flags(job::CREATION_FLAGS);
        // From here on, dropping the tree ends the program, so an error leaves nothing.
        let tree = Self {
            child: command.spawn()?,
            job: Some(job),
        };
        if let Some(job) = &tree.job {
            job.add(&tree.child)?;
        }
        job::resume(&tree.child)?;
        Ok(tree)
    }

    #[cfg(not(windows))]
    fn start(command: &mut Command) -> io::Result<Self> {
        Ok(Self {
            child: command.spawn()?,
        })
    }

    fn end(&mut self) {
        #[cfg(windows)]
        drop(self.job.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        self.end();
    }
}

#[cfg(windows)]
#[allow(
    unsafe_code,
    reason = "Win32 job objects and thread resume; every block has a SAFETY note"
)]
mod job {
    use std::io;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::process::Child;
    use std::ptr;

    use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    };
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };
    use windows_sys::Win32::System::Threading::{
        CREATE_NO_WINDOW, CREATE_SUSPENDED, OpenThread, ResumeThread, THREAD_SUSPEND_RESUME,
    };

    /// No console window, and nothing runs before [`resume`].
    pub(super) const CREATION_FLAGS: u32 = CREATE_NO_WINDOW | CREATE_SUSPENDED;

    /// A job whose processes all end when it is dropped.
    pub(super) struct Job(OwnedHandle);

    /// Takes ownership of a handle a Win32 call just returned.
    fn owned(handle: HANDLE) -> io::Result<OwnedHandle> {
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the handle is valid (checked above) and nothing else owns it.
        Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
    }

    fn check(result: i32) -> io::Result<()> {
        if result == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    impl Job {
        pub(super) fn new() -> io::Result<Self> {
            // SAFETY: both arguments may be null: default security, no name.
            let job = owned(unsafe { CreateJobObjectW(ptr::null(), ptr::null()) })?;
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            // SAFETY: the job handle is open, and the pointer and size describe `info`,
            // the structure this information class takes.
            check(unsafe {
                SetInformationJobObject(
                    job.as_raw_handle(),
                    JobObjectExtendedLimitInformation,
                    (&raw const info).cast(),
                    size_of_val(&info) as u32,
                )
            })?;
            Ok(Self(job))
        }

        pub(super) fn add(&self, child: &Child) -> io::Result<()> {
            // SAFETY: both handles are open for the duration of the call.
            check(unsafe {
                AssignProcessToJobObject(self.0.as_raw_handle(), child.as_raw_handle())
            })
        }
    }

    /// Lets a child created suspended run. `std` does not give its thread handle, so the
    /// thread is looked up; a suspended new process has exactly one.
    pub(super) fn resume(child: &Child) -> io::Result<()> {
        // SAFETY: takes no pointers; the process id is ignored for a thread snapshot.
        let snapshot = owned(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) })?;
        let mut entry = THREADENTRY32 {
            dwSize: size_of::<THREADENTRY32>() as u32,
            ..Default::default()
        };
        // SAFETY: the snapshot is open and `entry` is writable with `dwSize` set.
        let mut more = unsafe { Thread32First(snapshot.as_raw_handle(), &raw mut entry) };
        while more != 0 {
            if entry.th32OwnerProcessID == child.id() {
                // SAFETY: takes no pointers. The thread exists: its process is suspended
                // and `child` keeps the process id from being reused.
                let thread =
                    owned(unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID) })?;
                // SAFETY: the thread handle is open with the right to resume.
                if unsafe { ResumeThread(thread.as_raw_handle()) } == u32::MAX {
                    return Err(io::Error::last_os_error());
                }
                return Ok(());
            }
            // SAFETY: as for `Thread32First`.
            more = unsafe { Thread32Next(snapshot.as_raw_handle(), &raw mut entry) };
        }
        Err(io::Error::from(io::ErrorKind::NotFound))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reading_stops_just_over_the_cap() {
        let flag = AtomicBool::new(false);
        assert_eq!(read_capped(&[7_u8; 10][..], 10, &flag).len(), 10);
        assert!(!flag.load(Ordering::Acquire));
        assert_eq!(read_capped(&[7_u8; 100][..], 10, &flag).len(), 11);
        assert!(flag.load(Ordering::Acquire));
    }
}
