//! Local Git collector for Worklog Assistant (ADR-0009, ADR-0013).
//!
//! - [`Git`]: finds and runs `git.exe` directly, read-only commands only, with a cleaned
//!   environment, a timeout and an output cap.
//! - [`scan`]: bounded discovery of repository folders under your scan roots.
//! - [`sync_local_git`]: inspects every repository, collects **your** commits (by author
//!   email) incrementally, and stores them as evidence with their clone and ref
//!   sightings.
//!
//! Nothing here writes to a repository, its configuration or Git's global configuration,
//! uses the network, or reads source code, diffs or file contents.
#![forbid(unsafe_code)]

mod collect;
mod discovery;
mod error;
mod inspect;
mod runner;
mod sync;

pub use collect::{Collected, CollectedCommit};
pub use discovery::{DEFAULT_EXCLUDED_NAMES, ScanOptions, ScanReport, has_git_entry, scan};
pub use error::{GitError, GitRefusal, IoKind, SyncError};
pub use inspect::{Repository, Worktree};
pub use runner::{Git, GitLimits};
pub use sync::{
    GitSyncReport, exclude_repository, forget_repository, local_git_source, sync_local_git,
};
