//! Errors. They never carry a secret or the text that was offered as a name or secret:
//! reasons are fixed strings and platform failures are codes.

use std::fmt;

/// The credential store operation that failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialOperation {
    /// Store or update.
    Write,
    /// Retrieve.
    Read,
    /// Delete.
    Delete,
    /// List this app's credentials.
    List,
}

impl fmt::Display for CredentialOperation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Write => "write",
            Self::Read => "read",
            Self::Delete => "delete",
            Self::List => "list",
        })
    }
}

/// Why a credential operation failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum CredentialError {
    /// The name is not a valid `WorklogAssistant/<provider>/<connection-id>` name. The
    /// offered text is never echoed: a token pasted into the wrong field must not leak.
    #[error("invalid credential name: {reason}")]
    InvalidName {
        /// Fixed description of the rule broken.
        reason: &'static str,
    },
    /// The secret is unusable (empty, too long, whitespace or control characters, not
    /// UTF-8). Its content is never included.
    #[error("invalid secret: {reason}")]
    InvalidSecret {
        /// Fixed description of the rule broken.
        reason: &'static str,
    },
    /// The Windows Credential Manager reported an error.
    #[error("Windows Credential Manager could not {operation} the credential: {}", describe(*code))]
    Platform {
        /// What was attempted.
        operation: CredentialOperation,
        /// The Win32 error code (`GetLastError`).
        code: u32,
    },
    /// No credential store exists on this platform.
    #[error("no credential store is available on this platform")]
    Unsupported,
}

/// Win32 error codes the Credential Manager documents, in words.
fn describe(code: u32) -> String {
    let text = match code {
        5 => "access denied",
        8 | 14 => "not enough memory",
        24 => "the secret is too long",
        87 => "invalid parameter",
        1004 => "invalid flags",
        1168 => "not found",
        1312 => "no logon session (the credential store is not available for this session)",
        1450 | 1453 => "insufficient system resources",
        2202 => "invalid user name",
        _ => "unexpected error",
    };
    format!("{text} (error {code})")
}
