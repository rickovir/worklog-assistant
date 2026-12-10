//! Running `git.exe` safely (ADR-0009, ADR-0013).
//!
//! - Git is started directly by absolute path, never through `cmd.exe`, PowerShell or
//!   another shell, with an argument array.
//! - Only the read-only commands of [`GitCommand`] can be built; there is no way to pass
//!   an arbitrary subcommand or argument.
//! - The environment is cleared and rebuilt from a short allowlist, so no `GIT_*`
//!   variable of the app's own environment (for example `GIT_DIR` or
//!   `GIT_EXTERNAL_DIFF`) reaches Git.
//! - Every call has a timeout and an output cap, and runs without a console window.

use std::ffi::{OsStr, OsString};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use crate::error::{GitError, GitRefusal, IoKind};

/// Oldest Git that supports every option used (`rev-parse --path-format`, 2.31).
const MIN_VERSION: (u32, u32) = (2, 31);

/// Refs that are not work: stashes, notes, and refs kept by history rewriting.
const EXCLUDED_REFS: [&str; 3] = [
    "--exclude=refs/stash",
    "--exclude=refs/notes/*",
    "--exclude=refs/original/*",
];

/// Configuration overrides passed on every call. Each one switches off a way a
/// repository's own configuration could make Git run a program, write, prompt, use the
/// network, or change the output the collector parses.
const SAFE_CONFIG: &[&str] = &[
    "core.fsmonitor=false",
    "core.untrackedCache=false",
    "core.quotepath=false",
    "i18n.logOutputEncoding=UTF-8",
    "log.showSignature=false",
    "log.showRoot=true",
    "log.mailmap=false",
    "diff.external=",
    "diff.algorithm=myers",
    "diff.renames=false",
    "diff.relative=false",
    "color.ui=false",
    "credential.helper=",
    "protocol.allow=never",
    "gc.auto=0",
    "maintenance.auto=false",
];

/// Environment variables copied from the app's environment; everything else is dropped.
const ENV_ALLOWLIST: &[&str] = &[
    "SystemRoot",
    "windir",
    "PATH",
    "TEMP",
    "TMP",
    "HOME",
    "USERPROFILE",
    "HOMEDRIVE",
    "HOMEPATH",
    "APPDATA",
    "LOCALAPPDATA",
    "ProgramData",
    "XDG_CONFIG_HOME",
];

/// Windows `CREATE_NO_WINDOW`: no console window flashes up.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Time and size limits for one Git call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GitLimits {
    /// A call running longer is stopped.
    pub timeout: Duration,
    /// A call writing more to stdout is stopped.
    pub max_output_bytes: usize,
}

impl Default for GitLimits {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(120),
            max_output_bytes: 64 * 1024 * 1024,
        }
    }
}

/// The read-only Git commands the collector may run. Arguments are fixed; the only
/// variable inputs are the working directory and commit hashes passed on stdin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GitCommand {
    /// `--version`.
    Version,
    /// `rev-parse`: worktree top level, Git directory, common directory, bare flag.
    RevParseLocation,
    /// `config --global --get-all user.email`.
    GlobalEmails,
    /// `config --show-scope --get-all user.email` (effective, with scopes).
    ScopedEmails,
    /// `config --get-regexp` for remote URLs.
    RemoteUrls,
    /// `worktree list --porcelain`.
    WorktreeList,
    /// `rev-list --max-parents=0 --all`: root commits.
    RootCommits,
    /// `rev-list --no-walk --all`: the commit every ref and worktree HEAD points at.
    Tips,
    /// `log --source --stdin --all`: hash, ref and author email of every commit not
    /// reachable from the known tips given on stdin.
    LogAuthors,
    /// `log --no-walk --stdin --numstat`: details of the commits given on stdin.
    LogDetails,
}

/// Field separator in `log` formats.
pub(crate) const FIELD: u8 = 0x1f;
/// Record start in the details format.
pub(crate) const RECORD: u8 = 0x1e;

impl GitCommand {
    fn args(self) -> Vec<&'static str> {
        match self {
            Self::Version => vec!["--version"],
            Self::RevParseLocation => vec![
                "rev-parse",
                "--path-format=absolute",
                "--show-toplevel",
                "--absolute-git-dir",
                "--git-common-dir",
                "--is-bare-repository",
            ],
            Self::GlobalEmails => vec!["config", "-z", "--global", "--get-all", "user.email"],
            Self::ScopedEmails => vec!["config", "-z", "--show-scope", "--get-all", "user.email"],
            Self::RemoteUrls => vec!["config", "-z", "--get-regexp", r"^remote\..*\.url$"],
            Self::WorktreeList => vec!["worktree", "list", "--porcelain", "-z"],
            Self::RootCommits => {
                let mut args = vec!["rev-list", "--max-parents=0"];
                args.extend(EXCLUDED_REFS);
                args.push("--all");
                args
            }
            Self::Tips => {
                let mut args = vec!["rev-list", "--no-walk"];
                args.extend(EXCLUDED_REFS);
                args.push("--all");
                args
            }
            Self::LogAuthors => {
                let mut args = vec![
                    "log",
                    "-z",
                    "--source",
                    "--no-color",
                    "--no-notes",
                    "--no-show-signature",
                    "--format=%H%x1f%S%x1f%ae",
                    "--ignore-missing",
                    "--stdin",
                ];
                // `--exclude` only applies to a following `--all`.
                args.extend(EXCLUDED_REFS);
                args.push("--all");
                args
            }
            Self::LogDetails => vec![
                "log",
                "-z",
                "--no-walk=unsorted",
                "--stdin",
                "--no-color",
                "--no-notes",
                "--no-show-signature",
                "--no-ext-diff",
                "--no-textconv",
                "--no-renames",
                "--no-relative",
                "--diff-merges=off",
                "--diff-algorithm=myers",
                "--root",
                "--numstat",
                "--format=%x1e%H%x1f%P%x1f%at%x1f%ct%x1f%ae%x1f%an%x1f%ce%x1f%cn%x1f%s%x1f%b",
            ],
        }
    }

    /// Exit code 1 of `config --get*` means "no such key".
    fn missing_key_is_empty(self) -> bool {
        matches!(
            self,
            Self::GlobalEmails | Self::ScopedEmails | Self::RemoteUrls
        )
    }

    /// The full argument list, as passed to the process.
    pub(crate) fn full_args(self) -> Vec<String> {
        let mut args = vec!["--no-pager".to_owned()];
        for setting in SAFE_CONFIG {
            args.push("-c".to_owned());
            args.push((*setting).to_owned());
        }
        args.extend(self.args().into_iter().map(str::to_owned));
        args
    }
}

/// A located and verified `git.exe`.
#[derive(Debug, Clone)]
pub struct Git {
    exe: PathBuf,
    version: String,
    limits: GitLimits,
    extra_env: Vec<(OsString, OsString)>,
}

impl Git {
    /// Finds Git: the configured path when given, otherwise the first `git.exe` in an
    /// absolute `PATH` entry (relative entries and the current directory are never
    /// searched). The program is verified with `--version`.
    ///
    /// # Errors
    /// [`GitError::NotFound`], or the reason the program is not usable.
    pub fn locate(configured: Option<&Path>) -> Result<Self, GitError> {
        if let Some(path) = configured {
            return Self::at(path);
        }
        let path = std::env::var_os("PATH").ok_or(GitError::NotFound)?;
        for dir in std::env::split_paths(&path) {
            if !dir.is_absolute() {
                continue;
            }
            let candidate = dir.join(executable_name());
            if candidate.is_file() {
                return Self::at(&candidate);
            }
        }
        Err(GitError::NotFound)
    }

    /// Uses the Git executable at `path`, which must be an absolute path to an existing
    /// `git.exe` that reports a supported version.
    ///
    /// # Errors
    /// [`GitError::InvalidExecutable`] or a run failure of `--version`.
    pub fn at(path: &Path) -> Result<Self, GitError> {
        if !path.is_absolute() {
            return Err(GitError::InvalidExecutable {
                reason: "the path must be absolute",
            });
        }
        let named_git = path
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case(executable_name()));
        if !named_git {
            return Err(GitError::InvalidExecutable {
                reason: "the file must be git.exe",
            });
        }
        if !path.is_file() {
            return Err(GitError::NotFound);
        }
        let mut git = Self {
            exe: path.to_path_buf(),
            version: String::new(),
            limits: GitLimits {
                timeout: Duration::from_secs(15),
                max_output_bytes: 4096,
            },
            extra_env: Vec::new(),
        };
        let output = git.run(None, GitCommand::Version, None)?;
        let text = String::from_utf8_lossy(&output).trim().to_owned();
        let version = text
            .strip_prefix("git version ")
            .ok_or(GitError::InvalidExecutable {
                reason: "it does not report a Git version",
            })?;
        if !supported(version) {
            return Err(GitError::InvalidExecutable {
                reason: "Git 2.31 or newer is required",
            });
        }
        git.version = version.to_owned();
        git.limits = GitLimits::default();
        Ok(git)
    }

    /// Replaces the limits.
    #[must_use]
    pub fn with_limits(mut self, limits: GitLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Reads global configuration from `global_config` instead of the user's
    /// `~/.gitconfig`, and ignores the system configuration. For tests, so they never
    /// read or depend on the real user's Git configuration.
    #[must_use]
    pub fn with_isolated_config(mut self, global_config: &Path) -> Self {
        self.extra_env.retain(|(key, _)| {
            key != OsStr::new("GIT_CONFIG_GLOBAL") && key != OsStr::new("GIT_CONFIG_NOSYSTEM")
        });
        self.extra_env
            .push(("GIT_CONFIG_GLOBAL".into(), global_config.as_os_str().into()));
        self.extra_env
            .push(("GIT_CONFIG_NOSYSTEM".into(), "1".into()));
        self
    }

    /// Absolute path of `git.exe`.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.exe
    }

    /// The version Git reported, for example `2.47.1.windows.2`.
    #[must_use]
    pub fn version(&self) -> &str {
        &self.version
    }

    /// The limits in use.
    #[must_use]
    pub fn limits(&self) -> GitLimits {
        self.limits
    }

    /// Runs `command` in `dir` (or the process directory when `None`), feeding `stdin`,
    /// and returns stdout.
    pub(crate) fn run(
        &self,
        dir: Option<&Path>,
        command: GitCommand,
        stdin: Option<&[u8]>,
    ) -> Result<Vec<u8>, GitError> {
        let mut process = Command::new(&self.exe);
        process
            .args(command.full_args())
            .env_clear()
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for key in ENV_ALLOWLIST {
            if let Some(value) = std::env::var_os(key) {
                process.env(key, value);
            }
        }
        process
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_NO_REPLACE_OBJECTS", "1")
            .env("GIT_PAGER", "")
            .env("LC_ALL", "C")
            .env("LANGUAGE", "C");
        for (key, value) in &self.extra_env {
            process.env(key, value);
        }
        if let Some(dir) = dir {
            process.current_dir(dir);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            process.creation_flags(CREATE_NO_WINDOW);
        }
        let child = process.spawn().map_err(|err| GitError::Spawn {
            kind: IoKind(err.kind()),
        })?;
        let output = wait_bounded(child, stdin, self.limits)?;
        if output.status_ok || (command.missing_key_is_empty() && output.code == Some(1)) {
            if output.status_ok {
                return Ok(output.stdout);
            }
            return Ok(Vec::new());
        }
        let refusal = GitRefusal::classify(&output.stderr);
        tracing::debug!(
            command = ?command,
            code = ?output.code,
            refusal = ?refusal,
            "git exited with an error"
        );
        Err(GitError::Refused {
            code: output.code,
            refusal,
        })
    }
}

fn executable_name() -> &'static str {
    if cfg!(windows) { "git.exe" } else { "git" }
}

fn supported(version: &str) -> bool {
    let mut parts = version.split('.').map(|part| part.parse::<u32>().ok());
    match (parts.next().flatten(), parts.next().flatten()) {
        (Some(major), Some(minor)) => (major, minor) >= MIN_VERSION,
        _ => false,
    }
}

struct Finished {
    status_ok: bool,
    code: Option<i32>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

/// Collects stdout (up to the cap) and stderr (first 64 KiB) on threads, feeds stdin,
/// and stops the process on timeout or when the cap is exceeded.
fn wait_bounded(
    mut child: Child,
    stdin: Option<&[u8]>,
    limits: GitLimits,
) -> Result<Finished, GitError> {
    const STDERR_CAP: usize = 64 * 1024;
    let over_limit = Arc::new(AtomicBool::new(false));

    let writer = match (child.stdin.take(), stdin) {
        (Some(mut pipe), Some(input)) => {
            let input = input.to_vec();
            Some(thread::spawn(move || {
                // A broken pipe means Git stopped reading (it failed); its exit status
                // reports why.
                let _ = pipe.write_all(&input);
            }))
        }
        _ => None,
    };
    let stdout = child.stdout.take().map(|pipe| {
        let flag = Arc::clone(&over_limit);
        let cap = limits.max_output_bytes;
        thread::spawn(move || read_capped(pipe, cap, Some(&flag)))
    });
    let stderr = child
        .stderr
        .take()
        .map(|pipe| thread::spawn(move || read_capped(pipe, STDERR_CAP, None)));

    let started = Instant::now();
    let status = loop {
        if over_limit.load(Ordering::Acquire) {
            stop(&mut child);
            join_all(writer, stdout, stderr);
            return Err(GitError::OutputLimit {
                limit_bytes: limits.max_output_bytes,
            });
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() >= limits.timeout => {
                stop(&mut child);
                join_all(writer, stdout, stderr);
                return Err(GitError::Timeout {
                    seconds: limits.timeout.as_secs(),
                });
            }
            Ok(None) => thread::sleep(Duration::from_millis(5)),
            Err(err) => {
                stop(&mut child);
                join_all(writer, stdout, stderr);
                return Err(GitError::Spawn {
                    kind: IoKind(err.kind()),
                });
            }
        }
    };
    if let Some(writer) = writer {
        let _ = writer.join();
    }
    let stdout = stdout
        .and_then(|handle| handle.join().ok())
        .unwrap_or_default();
    let stderr = stderr
        .and_then(|handle| handle.join().ok())
        .unwrap_or_default();
    if over_limit.load(Ordering::Acquire) {
        return Err(GitError::OutputLimit {
            limit_bytes: limits.max_output_bytes,
        });
    }
    Ok(Finished {
        status_ok: status.success(),
        code: status.code(),
        stdout,
        stderr,
    })
}

fn stop(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

type Reader = thread::JoinHandle<Vec<u8>>;

fn join_all(
    writer: Option<thread::JoinHandle<()>>,
    stdout: Option<Reader>,
    stderr: Option<Reader>,
) {
    if let Some(handle) = writer {
        let _ = handle.join();
    }
    if let Some(handle) = stdout {
        let _ = handle.join();
    }
    if let Some(handle) = stderr {
        let _ = handle.join();
    }
}

/// Reads until EOF, keeping at most `cap` bytes. With `over_limit`, exceeding the cap sets
/// the flag and stops reading (the caller then stops the process); without it, the rest
/// is drained and dropped so the process never blocks on a full pipe.
fn read_capped(mut pipe: impl Read, cap: usize, over_limit: Option<&AtomicBool>) -> Vec<u8> {
    let mut kept = Vec::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = match pipe.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(read) => read,
        };
        let room = cap.saturating_sub(kept.len());
        if read > room {
            kept.extend_from_slice(&buffer[..room]);
            if let Some(flag) = over_limit {
                flag.store(true, Ordering::Release);
                break;
            }
        } else {
            kept.extend_from_slice(&buffer[..read]);
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_older_than_2_31_are_refused() {
        assert!(supported("2.47.1.windows.2"));
        assert!(supported("2.31.0"));
        assert!(supported("3.0.0"));
        assert!(!supported("2.30.9"));
        assert!(!supported("garbage"));
    }

    #[test]
    fn every_command_is_read_only_and_disables_external_programs() {
        let read_only = [
            "--version",
            "rev-parse",
            "config",
            "worktree",
            "rev-list",
            "log",
        ];
        for command in [
            GitCommand::Version,
            GitCommand::RevParseLocation,
            GitCommand::GlobalEmails,
            GitCommand::ScopedEmails,
            GitCommand::RemoteUrls,
            GitCommand::WorktreeList,
            GitCommand::RootCommits,
            GitCommand::Tips,
            GitCommand::LogAuthors,
            GitCommand::LogDetails,
        ] {
            let args = command.full_args();
            assert_eq!(args[0], "--no-pager");
            for setting in [
                "core.fsmonitor=false",
                "diff.external=",
                "credential.helper=",
            ] {
                assert!(args.iter().any(|a| a == setting), "{command:?} {setting}");
            }
            let subcommand = &args[1 + 2 * SAFE_CONFIG.len()];
            assert!(read_only.contains(&subcommand.as_str()), "{command:?}");
            if subcommand == "config" {
                assert!(
                    args.iter().any(|a| a == "--get-all" || a == "--get-regexp"),
                    "config only reads"
                );
            }
            if subcommand == "worktree" {
                assert_eq!(args[args.len() - 3..], ["list", "--porcelain", "-z"]);
            }
        }
        let details = GitCommand::LogDetails.full_args();
        for flag in ["--no-ext-diff", "--no-textconv", "--no-show-signature"] {
            assert!(details.iter().any(|a| a == flag), "{flag}");
        }
    }

    #[test]
    fn excluded_refs_come_before_all() {
        for command in [
            GitCommand::LogAuthors,
            GitCommand::Tips,
            GitCommand::RootCommits,
        ] {
            let args = command.full_args();
            let all = args.iter().position(|a| a == "--all").unwrap();
            let last_exclude = args
                .iter()
                .rposition(|a| a.starts_with("--exclude="))
                .unwrap();
            assert!(last_exclude < all, "{command:?}");
        }
    }

    #[test]
    fn relative_and_non_git_paths_are_refused() {
        assert_eq!(
            Git::at(Path::new("git.exe")).unwrap_err(),
            GitError::InvalidExecutable {
                reason: "the path must be absolute"
            }
        );
        let other = std::env::temp_dir().join("not-git.exe");
        assert!(matches!(
            Git::at(&other).unwrap_err(),
            GitError::InvalidExecutable { .. }
        ));
    }

    #[test]
    fn capped_reads_keep_the_limit_and_flag_the_overflow() {
        let flag = AtomicBool::new(false);
        let kept = read_capped(&[7_u8; 100][..], 10, Some(&flag));
        assert_eq!(kept.len(), 10);
        assert!(flag.load(Ordering::Acquire));
        let drained = read_capped(&[7_u8; 100][..], 10, None);
        assert_eq!(drained.len(), 10);
    }
}
