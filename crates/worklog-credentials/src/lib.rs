//! Connection tokens for Worklog Assistant (ADR-0012).
//!
//! Tokens for GitHub, GitLab Self-Managed and Jira Cloud connections live in the Windows Credential
//! Manager of the current user, never in SQLite, logs, errors or exports. The database
//! stores only a [`CredentialName`] (`WorklogAssistant/<provider>/<connection-id>`).
//!
//! - [`Secret`] holds a token: no `Clone`, `Display` or `Serialize`; `Debug` prints
//!   `<redacted>`; its memory is zeroed on drop. This crate does not depend on serde, so
//!   no other crate can make a `Secret` serializable.
//! - [`CredentialStore`] is the port; [`WindowsCredentialStore`] the Win32 implementation
//!   (Windows only); [`MemoryCredentialStore`] a fake for tests.
//! - [`CredentialSpace`] keeps the tokens of the installed app and of debug builds apart: a
//!   [`WindowsCredentialStore`] works with the entries of one space only (ADR-0024).
//! - Only entries under the prefix of a space can be expressed, so credentials of other tools
//!   (for example GitHub CLI's `gh:github.com:` or Git's `git:https://…`) can never be
//!   read, written or deleted through this crate.
#![deny(unsafe_code)]

mod error;
mod memory;
mod name;
mod secret;
mod store;

#[cfg(windows)]
#[allow(
    unsafe_code,
    reason = "Win32 Credential Manager FFI; every block has a SAFETY note"
)]
mod windows;

pub use error::{CredentialError, CredentialOperation};
pub use memory::MemoryCredentialStore;
pub use name::{CredentialName, CredentialProvider, CredentialSpace, NAME_PREFIX};
pub use secret::{MAX_SECRET_BYTES, Secret};
pub use store::CredentialStore;

#[cfg(windows)]
pub use windows::WindowsCredentialStore;
