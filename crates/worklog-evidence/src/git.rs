//! Validated Git values: commit hashes and email addresses.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::error::EvidenceError;

/// A full commit hash: 40 (SHA-1) or 64 (SHA-256) hexadecimal characters, stored in
/// lowercase. Abbreviated hashes are rejected because they are not stable identities.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct CommitSha(String);

impl CommitSha {
    /// Parses and lowercases a full commit hash.
    ///
    /// # Errors
    /// [`EvidenceError::InvalidCommitSha`] for any other length or a non-hex character.
    pub fn parse(text: &str) -> Result<Self, EvidenceError> {
        let text = text.trim();
        if !matches!(text.len(), 40 | 64) || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(EvidenceError::InvalidCommitSha);
        }
        Ok(Self(text.to_ascii_lowercase()))
    }

    /// The lowercase hexadecimal form.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for CommitSha {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl TryFrom<String> for CommitSha {
    type Error = EvidenceError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

impl From<CommitSha> for String {
    fn from(value: CommitSha) -> Self {
        value.0
    }
}

/// An email address, normalised to lowercase for case-insensitive matching.
///
/// Only *your own* addresses are ever held in evidence (ADR-0008); another person's
/// address has no place in the model.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Email(String);

impl Email {
    /// Parses an address of the form `local@domain` (surrounding whitespace ignored).
    ///
    /// # Errors
    /// [`EvidenceError::InvalidEmail`] when there is not exactly one `@` with text on both
    /// sides, or the address contains whitespace.
    pub fn parse(text: &str) -> Result<Self, EvidenceError> {
        let text = text.trim();
        let valid = match text.split_once('@') {
            Some((local, domain)) => {
                !local.is_empty()
                    && !domain.is_empty()
                    && !domain.contains('@')
                    && !text.chars().any(char::is_whitespace)
            }
            None => false,
        };
        if !valid {
            return Err(EvidenceError::InvalidEmail);
        }
        Ok(Self(text.to_lowercase()))
    }

    /// The normalised (lowercase) address.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Email {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl TryFrom<String> for Email {
    type Error = EvidenceError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

impl From<Email> for String {
    fn from(value: Email) -> Self {
        value.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commit_sha_accepts_full_sha1_and_sha256_and_lowercases() {
        let sha1 = CommitSha::parse("ABCDEF0123456789abcdef0123456789ABCDEF01").unwrap();
        assert_eq!(sha1.as_str(), "abcdef0123456789abcdef0123456789abcdef01");
        assert!(CommitSha::parse(&"a".repeat(64)).is_ok());
    }

    #[test]
    fn commit_sha_rejects_abbreviated_and_non_hex() {
        for bad in ["abc1234", &"g".repeat(40), &"a".repeat(41), ""] {
            assert_eq!(CommitSha::parse(bad), Err(EvidenceError::InvalidCommitSha));
        }
    }

    #[test]
    fn email_is_case_insensitive_and_validated() {
        assert_eq!(
            Email::parse(" Me@Example.COM ").unwrap(),
            Email::parse("me@example.com").unwrap()
        );
        for bad in ["", "me", "@x", "me@", "a@b@c", "me @x.com"] {
            assert_eq!(Email::parse(bad), Err(EvidenceError::InvalidEmail), "{bad}");
        }
    }

    #[test]
    fn errors_do_not_echo_the_input() {
        let err = Email::parse("secret-person-at-example").unwrap_err();
        assert!(!err.to_string().contains("secret"));
    }
}
