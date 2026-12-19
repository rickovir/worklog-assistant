//! [`Auth`]: how a request signs in, and the one place that builds the header.

use std::fmt;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use ureq::http::HeaderValue;
use worklog_credentials::Secret;
use zeroize::Zeroizing;

use crate::HttpError;

/// The `Authorization` header of a request.
///
/// `Debug` names the kind only: neither the token nor the user name (an email address for
/// Jira) is printed.
#[derive(Clone, Copy)]
pub enum Auth<'a> {
    /// `Bearer <token>` (GitHub, GitLab).
    Bearer(&'a Secret),
    /// `Basic base64(user:token)` (Jira Cloud, with the account's email address).
    Basic {
        /// The user name. It must not be empty or contain a colon or control characters.
        user: &'a str,
        /// The token, in place of a password.
        token: &'a Secret,
    },
}

impl fmt::Debug for Auth<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Bearer(_) => "Bearer(<redacted>)",
            Self::Basic { .. } => "Basic(<redacted>)",
        })
    }
}

impl Auth<'_> {
    /// The header value, marked sensitive. Every buffer holding the token is zeroed when
    /// dropped; `ureq` keeps its own copy inside the returned value.
    pub(crate) fn header_value(self) -> Result<HeaderValue, HttpError> {
        let text = match self {
            Self::Bearer(token) => {
                Zeroizing::new(format!("Bearer {}", token.expose()).into_bytes())
            }
            Self::Basic { user, token } => basic(user, token)?,
        };
        let mut value = HeaderValue::from_bytes(&text).map_err(|_| HttpError::Other)?;
        value.set_sensitive(true);
        Ok(value)
    }
}

fn basic(user: &str, token: &Secret) -> Result<Zeroizing<Vec<u8>>, HttpError> {
    const SCHEME: &[u8] = b"Basic ";
    // A colon would end the user name early (RFC 7617).
    if user.is_empty() || user.contains(':') || user.chars().any(char::is_control) {
        return Err(HttpError::InvalidUserName);
    }
    // Sized up front: a growing buffer would leave unzeroed copies behind.
    let length = user.len() + 1 + token.expose().len();
    let mut pair = Zeroizing::new(Vec::with_capacity(length));
    pair.extend_from_slice(user.as_bytes());
    pair.push(b':');
    pair.extend_from_slice(token.expose().as_bytes());
    let encoded = base64::encoded_len(length, true).ok_or(HttpError::Other)?;
    let mut text = Zeroizing::new(vec![0_u8; SCHEME.len() + encoded]);
    text[..SCHEME.len()].copy_from_slice(SCHEME);
    STANDARD
        .encode_slice(&*pair, &mut text[SCHEME.len()..])
        .map_err(|_| HttpError::Other)?;
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secret(text: &str) -> Secret {
        Secret::new(text.to_owned()).unwrap()
    }

    #[test]
    fn both_schemes_build_the_documented_header() {
        let token = secret("open sesame");
        let bearer = Auth::Bearer(&token).header_value().unwrap();
        assert_eq!(bearer.to_str().unwrap(), "Bearer open sesame");
        // The example of RFC 7617 §2.
        let basic = Auth::Basic {
            user: "Aladdin",
            token: &token,
        }
        .header_value()
        .unwrap();
        assert_eq!(
            basic.to_str().unwrap(),
            "Basic QWxhZGRpbjpvcGVuIHNlc2FtZQ=="
        );
        assert!(bearer.is_sensitive() && basic.is_sensitive());
    }

    #[test]
    fn debug_shows_neither_token_nor_user() {
        let token = secret("t0ken");
        let basic = Auth::Basic {
            user: "me@example.com",
            token: &token,
        };
        assert_eq!(format!("{basic:?}"), "Basic(<redacted>)");
        assert_eq!(format!("{:?}", Auth::Bearer(&token)), "Bearer(<redacted>)");
        let value = format!("{:?}", basic.header_value().unwrap());
        assert_eq!(value, "Sensitive");
    }

    #[test]
    fn user_names_that_would_change_the_meaning_are_refused() {
        let token = secret("t0ken");
        for user in ["", "me:admin", "me\r\nX-Evil: 1"] {
            let auth = Auth::Basic {
                user,
                token: &token,
            };
            assert_eq!(auth.header_value(), Err(HttpError::InvalidUserName));
        }
    }
}
