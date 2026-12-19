//! Connection details, checked before any request: the site, its cloud ID, the account's
//! email address, and which API root a token works with.

use std::fmt;

use crate::JiraError;

/// API root for tokens with scopes; the cloud ID follows.
pub const GATEWAY: &str = "https://api.atlassian.com/ex/jira";

const CLOUD_SUFFIX: &str = ".atlassian.net";

/// A Jira Cloud site, such as `demo.atlassian.net`.
///
/// Only `<name>.atlassian.net` is accepted, so a token cannot be sent to a mistyped or
/// foreign host.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct JiraSite {
    host: String,
}

impl JiraSite {
    /// Reads a site address as people paste it: `demo.atlassian.net`,
    /// `https://Demo.atlassian.net/`, or a link to a page on the site, of which only the
    /// host is kept.
    ///
    /// # Errors
    /// [`JiraError::InvalidSite`] for `http`, a user name, a port other than 443, or a
    /// host that is not `<name>.atlassian.net`. The text is never echoed.
    pub fn parse(text: &str) -> Result<Self, JiraError> {
        let invalid = |reason| JiraError::InvalidSite { reason };
        let text = text.trim().to_ascii_lowercase();
        let rest = match text.split_once("://") {
            Some(("https", rest)) => rest,
            Some(_) => return Err(invalid("it must start with https://")),
            None => text.as_str(),
        };
        let authority = rest.split(['/', '?', '#', '\\']).next().unwrap_or_default();
        if authority.contains('@') {
            return Err(invalid("leave out user names and email addresses"));
        }
        let host = match authority.split_once(':') {
            Some((host, "443")) => host,
            Some(_) => return Err(invalid("leave out the port")),
            None => authority,
        };
        let name = host
            .strip_suffix(CLOUD_SUFFIX)
            .ok_or(invalid("enter the address that ends in .atlassian.net"))?;
        let valid = (1..=63).contains(&name.len())
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && !name.starts_with('-')
            && !name.ends_with('-');
        if !valid {
            return Err(invalid("it should look like your-site.atlassian.net"));
        }
        Ok(Self {
            host: host.to_owned(),
        })
    }

    /// The host, `demo.atlassian.net`: also the connection id in the credential name
    /// `WorklogAssistant/jira/<site>`.
    #[must_use]
    pub fn host(&self) -> &str {
        &self.host
    }

    /// `https://demo.atlassian.net`.
    #[must_use]
    pub fn base_url(&self) -> String {
        format!("https://{}", self.host)
    }
}

/// The ID of a site in Atlassian's cloud, part of the address for tokens with scopes.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CloudId(String);

impl CloudId {
    /// Reads a cloud ID, as found by [`find_cloud_id`](crate::find_cloud_id) or copied by
    /// hand. Only characters that are safe in a URL path are accepted.
    ///
    /// # Errors
    /// [`JiraError::InvalidCloudId`]. The text is never echoed.
    pub fn parse(text: &str) -> Result<Self, JiraError> {
        let text = text.trim();
        let valid = (1..=64).contains(&text.len())
            && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
        if !valid {
            return Err(JiraError::InvalidCloudId);
        }
        Ok(Self(text.to_owned()))
    }

    /// The ID.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The email address of the Atlassian account a token belongs to: the user name of Basic
/// authentication. `Debug` does not print it.
#[derive(Clone, PartialEq, Eq)]
pub struct AccountEmail(String);

impl AccountEmail {
    /// Checks only what signing in needs; Jira decides whether the account exists.
    ///
    /// # Errors
    /// [`JiraError::InvalidEmail`]. The text is never echoed.
    pub fn parse(text: &str) -> Result<Self, JiraError> {
        let text = text.trim();
        let has_parts = text
            .split_once('@')
            .is_some_and(|(user, domain)| !user.is_empty() && !domain.is_empty());
        let unusable = |c: char| c == ':' || c.is_whitespace() || c.is_control();
        if !has_parts || text.len() > 254 || text.chars().any(unusable) {
            return Err(JiraError::InvalidEmail);
        }
        Ok(Self(text.to_owned()))
    }

    /// The address.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for AccountEmail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AccountEmail(<redacted>)")
    }
}

/// How an API token was created. The app cannot tell from the token, so you say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    /// "Create API token with scopes": limited to what you selected. Recommended.
    Scoped,
    /// "Create API token": can do everything your account can.
    Classic,
}

/// Where requests for a site go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JiraEndpoint {
    kind: TokenKind,
    base: String,
}

impl JiraEndpoint {
    /// For a token with scopes: `https://api.atlassian.com/ex/jira/{cloudId}`.
    #[must_use]
    pub fn scoped(cloud_id: &CloudId) -> Self {
        Self {
            kind: TokenKind::Scoped,
            base: format!("{GATEWAY}/{}", cloud_id.as_str()),
        }
    }

    /// For a token without scopes: the site itself.
    #[must_use]
    pub fn classic(site: &JiraSite) -> Self {
        Self {
            kind: TokenKind::Classic,
            base: site.base_url(),
        }
    }

    /// The token kind this endpoint is for.
    #[must_use]
    pub fn kind(&self) -> TokenKind {
        self.kind
    }

    /// The address before `/rest/api/3`.
    #[must_use]
    pub fn base(&self) -> &str {
        &self.base
    }
}

#[cfg(test)]
mod tests {
    use worklog_credentials::{CredentialName, CredentialProvider};

    use super::*;

    #[test]
    fn site_addresses_are_normalised() {
        for text in [
            "demo.atlassian.net",
            "  https://Demo.Atlassian.net/ ",
            "https://demo.atlassian.net:443",
            "https://demo.atlassian.net/jira/your-work?x=1#top",
            "demo.atlassian.net/browse/DEMO-12",
        ] {
            let site = JiraSite::parse(text).unwrap();
            assert_eq!(site.host(), "demo.atlassian.net", "{text}");
            assert_eq!(site.base_url(), "https://demo.atlassian.net");
        }
    }

    #[test]
    fn other_addresses_are_refused_without_echoing_them() {
        for text in [
            "",
            "demo",
            "http://demo.atlassian.net",
            "ftp://demo.atlassian.net",
            "https://demo.atlassian.net:8443",
            "https://me@demo.atlassian.net",
            "https://demo.atlassian.net@evil.example",
            "https://demo.atlassian.net.evil.example",
            "https://evil.example/demo.atlassian.net",
            "https://evil.example\\.atlassian.net",
            "https://demoatlassian.net",
            ".atlassian.net",
            "-demo.atlassian.net",
            "a.b.atlassian.net",
            "de mo.atlassian.net",
            "démo.atlassian.net",
            "jira.example.com",
        ] {
            let err = JiraSite::parse(text).unwrap_err();
            assert!(matches!(err, JiraError::InvalidSite { .. }), "{text}");
            assert!(!err.to_string().contains("evil"), "{err}");
        }
    }

    #[test]
    fn a_site_names_its_credential() {
        let site = JiraSite::parse("https://demo.atlassian.net").unwrap();
        let name = CredentialName::new(CredentialProvider::Jira, site.host()).unwrap();
        assert_eq!(name.as_str(), "WorklogAssistant/jira/demo.atlassian.net");
    }

    #[test]
    fn cloud_ids_cannot_leave_their_path_segment() {
        let id = CloudId::parse(" 11223344-a1b2-3b33-c444-def123456789 ").unwrap();
        assert_eq!(
            JiraEndpoint::scoped(&id).base(),
            "https://api.atlassian.com/ex/jira/11223344-a1b2-3b33-c444-def123456789"
        );
        for text in ["", "a/b", "..", "a?b", "a%2Fb", &"a".repeat(65)] {
            assert_eq!(CloudId::parse(text), Err(JiraError::InvalidCloudId));
        }
    }

    #[test]
    fn emails_are_checked_and_never_printed() {
        let email = AccountEmail::parse(" me@example.com ").unwrap();
        assert_eq!(email.as_str(), "me@example.com");
        assert_eq!(format!("{email:?}"), "AccountEmail(<redacted>)");
        for text in [
            "",
            "me",
            "@x",
            "me@",
            "me:x@example.com",
            "m e@x",
            "me@x\n.y",
        ] {
            assert_eq!(AccountEmail::parse(text), Err(JiraError::InvalidEmail));
        }
    }
}
