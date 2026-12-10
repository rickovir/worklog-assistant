//! Collector errors. Messages are fixed, actionable text: they never contain Git's raw
//! output, remote URLs or environment values.

use std::fmt;
use std::io;

/// Why Git refused or could not read a repository, recognised from its (English) error
/// message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitRefusal {
    /// "detected dubious ownership": the folder belongs to another Windows user. Git's
    /// `safe.directory` setting decides this; the app never changes it.
    DubiousOwnership,
    /// Not a Git repository, or its `.git` file points nowhere.
    NotARepository,
    /// The repository is damaged (bad object, corrupt pack).
    Corrupt,
    /// Anything else Git reported.
    Other,
}

impl GitRefusal {
    pub(crate) fn classify(stderr: &[u8]) -> Self {
        let text = String::from_utf8_lossy(stderr).to_lowercase();
        if text.contains("dubious ownership") || text.contains("safe.directory") {
            Self::DubiousOwnership
        } else if text.contains("not a git repository") || text.contains("invalid gitfile") {
            Self::NotARepository
        } else if text.contains("corrupt")
            || text.contains("bad object")
            || text.contains("loose object")
        {
            Self::Corrupt
        } else {
            Self::Other
        }
    }
}

/// A failure running Git or reading its output.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum GitError {
    /// No usable `git.exe` was found on `PATH` (or at the configured path).
    #[error("Git was not found; install Git for Windows or set the path to git.exe")]
    NotFound,
    /// The configured or found program is not an acceptable Git executable.
    #[error("the Git executable is not usable: {reason}")]
    InvalidExecutable {
        /// Which check failed.
        reason: &'static str,
    },
    /// Git could not be started.
    #[error("Git could not be started ({kind})")]
    Spawn {
        /// The I/O error kind.
        kind: IoKind,
    },
    /// Git did not finish in time and was stopped.
    #[error("Git did not finish within {seconds} s and was stopped")]
    Timeout {
        /// The limit.
        seconds: u64,
    },
    /// Git produced more output than allowed and was stopped.
    #[error("Git produced more than {limit_bytes} bytes of output and was stopped")]
    OutputLimit {
        /// The limit.
        limit_bytes: usize,
    },
    /// Git exited with an error.
    #[error("{}", refusal_message(*refusal, *code))]
    Refused {
        /// Exit code, when Git exited normally.
        code: Option<i32>,
        /// What the error was about.
        refusal: GitRefusal,
    },
    /// Git's output did not have the expected shape.
    #[error("Git returned output the collector does not understand ({what})")]
    UnexpectedOutput {
        /// Which output.
        what: &'static str,
    },
}

fn refusal_message(refusal: GitRefusal, code: Option<i32>) -> String {
    let code = code.map_or_else(|| "no exit code".to_owned(), |c| format!("exit code {c}"));
    match refusal {
        GitRefusal::DubiousOwnership => format!(
            "Git refuses this repository because it is owned by another Windows user \
             (\"dubious ownership\", {code}). Take ownership of the folder, or add it to \
             safe.directory yourself; the app never changes Git configuration"
        ),
        GitRefusal::NotARepository => format!(
            "this folder is not a readable Git repository; its .git entry may point to a \
             moved or deleted location ({code})"
        ),
        GitRefusal::Corrupt => {
            format!("Git reports the repository is damaged; run `git fsck` in it ({code})")
        }
        GitRefusal::Other => format!("Git failed reading the repository ({code})"),
    }
}

impl GitError {
    /// Short stable identifier, stored as the repository's error code.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotFound => "git_not_found",
            Self::InvalidExecutable { .. } => "git_invalid",
            Self::Spawn { .. } => "git_spawn_failed",
            Self::Timeout { .. } => "git_timeout",
            Self::OutputLimit { .. } => "git_output_limit",
            Self::Refused { refusal, .. } => match refusal {
                GitRefusal::DubiousOwnership => "dubious_ownership",
                GitRefusal::NotARepository => "not_a_repository",
                GitRefusal::Corrupt => "repository_corrupt",
                GitRefusal::Other => "git_failed",
            },
            Self::UnexpectedOutput { .. } => "git_unexpected_output",
        }
    }

    /// Whether the repository itself cannot be read (as opposed to Git failing on it).
    #[must_use]
    pub fn is_unreadable(&self) -> bool {
        matches!(
            self,
            Self::Refused {
                refusal: GitRefusal::DubiousOwnership
                    | GitRefusal::NotARepository
                    | GitRefusal::Corrupt,
                ..
            }
        )
    }
}

/// An [`io::ErrorKind`] that is `Eq` and prints without the OS message (which can
/// contain paths).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IoKind(pub io::ErrorKind);

impl fmt::Display for IoKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// A failure of a whole sync (as opposed to one repository).
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum SyncError {
    /// Git itself is unusable.
    #[error(transparent)]
    Git(#[from] GitError),
    /// The database failed.
    #[error("the database failed during the Git sync: {0}")]
    Store(#[from] worklog_core::StoreError),
}
