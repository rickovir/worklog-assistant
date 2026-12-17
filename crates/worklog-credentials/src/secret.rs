//! [`Secret`]: a token that cannot be printed, cloned or serialized by accident.

use std::fmt;

use zeroize::{Zeroize, Zeroizing};

use crate::CredentialError;

/// Largest secret the Windows Credential Manager stores (`CRED_MAX_CREDENTIAL_BLOB_SIZE`).
pub const MAX_SECRET_BYTES: usize = 2560;

/// A connection token.
///
/// - `Debug` prints `Secret(<redacted>)`; there is no `Display`.
/// - Not `Clone`: every copy is deliberate, through [`Secret::expose`].
/// - Not serializable: this crate has no serde dependency, and the orphan rule stops
///   other crates from adding one.
/// - Its memory is zeroed when it is dropped, and also when it is rejected.
///
/// ```compile_fail
/// fn serializable<T: serde::Serialize>() {}
/// serializable::<worklog_credentials::Secret>();
/// ```
///
/// ```compile_fail
/// fn cloneable<T: Clone>() {}
/// cloneable::<worklog_credentials::Secret>();
/// ```
///
/// ```compile_fail
/// let secret = worklog_credentials::Secret::new("t".to_owned()).unwrap();
/// let _ = format!("{secret}");
/// ```
pub struct Secret(Zeroizing<String>);

impl Secret {
    /// Takes ownership of a token without copying it.
    ///
    /// # Errors
    /// [`CredentialError::InvalidSecret`] for an empty value, more than
    /// [`MAX_SECRET_BYTES`], leading or trailing whitespace, or control characters. The
    /// rejected value is zeroed.
    pub fn new(value: String) -> Result<Self, CredentialError> {
        let value = Zeroizing::new(value);
        let reason = if value.is_empty() {
            Some("empty")
        } else if value.len() > MAX_SECRET_BYTES {
            Some("longer than 2560 bytes")
        } else if value.trim() != value.as_str() {
            Some("leading or trailing whitespace")
        } else if value.chars().any(char::is_control) {
            Some("contains control characters")
        } else {
            None
        };
        match reason {
            Some(reason) => Err(CredentialError::InvalidSecret { reason }),
            None => Ok(Self(value)),
        }
    }

    /// Takes the bytes read from a credential store. Invalid UTF-8 is zeroed and rejected.
    pub(crate) fn from_bytes(bytes: Vec<u8>) -> Result<Self, CredentialError> {
        match String::from_utf8(bytes) {
            Ok(text) => Self::new(text),
            Err(err) => {
                let mut bytes = err.into_bytes();
                bytes.zeroize();
                Err(CredentialError::InvalidSecret {
                    reason: "stored credential is not UTF-8",
                })
            }
        }
    }

    /// The token, for the one place that needs it (an `Authorization` header). Do not
    /// keep the reference longer than that.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(<redacted>)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str = "glpat-UnitTestToken-0123456789";

    #[test]
    fn debug_never_shows_the_token() {
        let secret = Secret::new(TOKEN.to_owned()).unwrap();
        assert_eq!(format!("{secret:?}"), "Secret(<redacted>)");
        assert_eq!(format!("{:?}", Some(&secret)), "Some(Secret(<redacted>))");
        assert_eq!(secret.expose(), TOKEN);
    }

    #[test]
    fn unusable_secrets_are_rejected_without_their_content() {
        let long = "x".repeat(MAX_SECRET_BYTES + 1);
        for (bad, reason) in [
            ("", "empty"),
            (" ghp_padded", "leading or trailing whitespace"),
            ("ghp_padded\n", "leading or trailing whitespace"),
            ("ghp_\u{7}bell", "contains control characters"),
            (long.as_str(), "longer than 2560 bytes"),
        ] {
            let err = Secret::new(bad.to_owned()).unwrap_err();
            assert_eq!(err, CredentialError::InvalidSecret { reason });
            if !bad.is_empty() {
                assert!(!err.to_string().contains(bad.trim()));
            }
        }
        assert!(Secret::new("x".repeat(MAX_SECRET_BYTES)).is_ok());
        assert!(Secret::from_bytes(vec![0xff, 0xfe, b'a']).is_err());
        assert_eq!(
            Secret::from_bytes(TOKEN.as_bytes().to_vec())
                .unwrap()
                .expose(),
            TOKEN
        );
    }
}
