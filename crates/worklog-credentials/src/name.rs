//! Credential names: `WorklogAssistant/<provider>/<connection-id>`.

use std::fmt;

use crate::CredentialError;

/// Every name this app uses starts with this prefix.
pub const NAME_PREFIX: &str = "WorklogAssistant/";

const MAX_CONNECTION_ID: usize = 128;

/// Providers whose connections need a token. Local Git needs none.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum CredentialProvider {
    /// github.com.
    GitHub,
    /// A GitLab Self-Managed instance.
    GitLab,
    /// A Jira Cloud site (ADR-0022).
    Jira,
}

impl CredentialProvider {
    /// `github`, `gitlab` or `jira`, as used in names and in the database.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::GitHub => "github",
            Self::GitLab => "gitlab",
            Self::Jira => "jira",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text {
            "github" => Some(Self::GitHub),
            "gitlab" => Some(Self::GitLab),
            "jira" => Some(Self::Jira),
            _ => None,
        }
    }
}

/// The name of one connection's credential: `WorklogAssistant/<provider>/<connection-id>`.
///
/// It identifies the credential and is not secret: it is what the database stores and
/// what the Credential Manager shows. A connection id is 1–128 characters of lowercase
/// ASCII letters, digits and `. _ - : [ ]`, so a provider instance key such as
/// `github.com` or `scm.example.com:8443` can be used, with a `-2` suffix for a second
/// connection to the same instance.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CredentialName {
    text: String,
    provider: CredentialProvider,
}

impl CredentialName {
    /// Builds the name of a connection's credential.
    ///
    /// # Errors
    /// [`CredentialError::InvalidName`] for an empty, too long or malformed connection id.
    pub fn new(provider: CredentialProvider, connection_id: &str) -> Result<Self, CredentialError> {
        validate_connection_id(connection_id)?;
        Ok(Self {
            text: format!("{NAME_PREFIX}{}/{connection_id}", provider.as_str()),
            provider,
        })
    }

    /// Parses a stored name.
    ///
    /// # Errors
    /// [`CredentialError::InvalidName`] for anything that is not this app's name format,
    /// including other tools' credentials such as `gh:github.com:`.
    pub fn parse(text: &str) -> Result<Self, CredentialError> {
        let rest = text
            .strip_prefix(NAME_PREFIX)
            .ok_or(CredentialError::InvalidName {
                reason: "not a Worklog Assistant credential name",
            })?;
        let (provider, connection_id) =
            rest.split_once('/').ok_or(CredentialError::InvalidName {
                reason: "expected WorklogAssistant/<provider>/<connection-id>",
            })?;
        let provider = CredentialProvider::parse(provider).ok_or(CredentialError::InvalidName {
            reason: "unknown provider",
        })?;
        Self::new(provider, connection_id)
    }

    /// The full name.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// The provider.
    #[must_use]
    pub fn provider(&self) -> CredentialProvider {
        self.provider
    }

    /// The connection id.
    #[must_use]
    pub fn connection_id(&self) -> &str {
        let prefix = NAME_PREFIX.len() + self.provider.as_str().len() + 1;
        &self.text[prefix..]
    }
}

fn validate_connection_id(id: &str) -> Result<(), CredentialError> {
    if id.is_empty() || id.len() > MAX_CONNECTION_ID {
        return Err(CredentialError::InvalidName {
            reason: "connection id must be 1 to 128 characters",
        });
    }
    let allowed = |b: u8| {
        b.is_ascii_lowercase()
            || b.is_ascii_digit()
            || matches!(b, b'.' | b'_' | b'-' | b':' | b'[' | b']')
    };
    if !id.bytes().all(allowed) {
        return Err(CredentialError::InvalidName {
            reason: "connection id may contain only lowercase letters, digits and . _ - : [ ]",
        });
    }
    Ok(())
}

impl fmt::Display for CredentialName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

impl fmt::Debug for CredentialName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "CredentialName({})", self.text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_follow_the_convention() {
        let github = CredentialName::new(CredentialProvider::GitHub, "github.com").unwrap();
        assert_eq!(github.as_str(), "WorklogAssistant/github/github.com");
        assert_eq!(github.connection_id(), "github.com");
        assert_eq!(github.provider(), CredentialProvider::GitHub);
        let gitlab =
            CredentialName::new(CredentialProvider::GitLab, "scm.example.com:8443-2").unwrap();
        assert_eq!(
            gitlab.as_str(),
            "WorklogAssistant/gitlab/scm.example.com:8443-2"
        );
        assert_eq!(CredentialName::parse(gitlab.as_str()).unwrap(), gitlab);
        let ipv6 = CredentialName::new(CredentialProvider::GitLab, "[fd00::1]:8443").unwrap();
        assert_eq!(CredentialName::parse(ipv6.as_str()).unwrap(), ipv6);
        let jira = CredentialName::new(CredentialProvider::Jira, "demo.atlassian.net").unwrap();
        assert_eq!(jira.as_str(), "WorklogAssistant/jira/demo.atlassian.net");
        assert_eq!(jira.connection_id(), "demo.atlassian.net");
        let parsed = CredentialName::parse(jira.as_str()).unwrap();
        assert_eq!(parsed, jira);
        assert_eq!(parsed.provider(), CredentialProvider::Jira);
    }

    #[test]
    fn other_tools_credentials_cannot_be_named() {
        for foreign in [
            "gh:github.com:",
            "git:https://github.com",
            "glab:gitlab.com",
            "LegacyGeneric:target=GitHub - https://api.github.com/me",
            "WorklogAssistant/github",
            "WorklogAssistant/bitbucket/x",
            "WorklogAssistant/Jira/demo.atlassian.net",
            "WorklogAssistant/jira/",
            "worklogassistant/github/github.com",
            "WorklogAssistant/github/",
            "WorklogAssistant/github/GitHub.com",
            "WorklogAssistant/github/a/b",
            "WorklogAssistant/github/a b",
        ] {
            assert!(CredentialName::parse(foreign).is_err(), "{foreign}");
        }
        assert!(CredentialName::new(CredentialProvider::GitHub, &"a".repeat(129)).is_err());
    }

    #[test]
    fn rejected_names_are_not_echoed() {
        let pasted_token = "ghp_ThisLooksLikeATokenPastedIntoTheWrongField";
        let err = CredentialName::parse(pasted_token).unwrap_err();
        assert!(!err.to_string().contains(pasted_token));
        assert!(!format!("{err:?}").contains(pasted_token));
    }
}
