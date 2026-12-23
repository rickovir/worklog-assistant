//! Credential names, `WorklogAssistant/<provider>/<connection-id>`, and the entries of the
//! Credential Manager they stand for.

use std::fmt;

use crate::CredentialError;

/// Every [`CredentialName`] starts with this prefix, also in the development app.
pub const NAME_PREFIX: &str = "WorklogAssistant/";

const MAX_CONNECTION_ID: usize = 128;

/// Whose tokens a store works with (ADR-0024). The installed app and the development app
/// have separate databases, and the app deletes tokens its own database does not know, so
/// neither may see the tokens of the other.
///
/// Databases store the same [`CredentialName`]s in both; only the entry in the Credential
/// Manager differs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CredentialSpace {
    /// The installed app: `WorklogAssistant/<provider>/<connection-id>`.
    Installed,
    /// Debug builds and tests: `WorklogAssistant-dev/<provider>/<connection-id>`.
    Development,
}

impl CredentialSpace {
    /// What every entry of this space starts with. No prefix is the start of another one.
    #[must_use]
    pub const fn prefix(self) -> &'static str {
        match self {
            Self::Installed => NAME_PREFIX,
            Self::Development => "WorklogAssistant-dev/",
        }
    }

    /// The entry in the Credential Manager that holds `name`.
    #[must_use]
    pub fn target(self, name: &CredentialName) -> String {
        format!("{}{}", self.prefix(), &name.text[NAME_PREFIX.len()..])
    }

    /// The name held by the entry `target`; `None` if it is not an entry of this space.
    #[must_use]
    pub fn name(self, target: &str) -> Option<CredentialName> {
        let rest = target.strip_prefix(self.prefix())?;
        CredentialName::parse(&format!("{NAME_PREFIX}{rest}")).ok()
    }
}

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
/// It identifies the credential and is not secret: it is what the database stores and,
/// for the installed app, what the Credential Manager shows (see [`CredentialSpace`]). A connection id is 1–128 characters of lowercase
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
    fn the_installed_and_the_development_app_never_share_an_entry() {
        use CredentialSpace::{Development, Installed};
        for provider in [
            CredentialProvider::GitHub,
            CredentialProvider::GitLab,
            CredentialProvider::Jira,
        ] {
            let name = CredentialName::new(provider, "demo.example.com:8443-2").unwrap();
            // Existing tokens of the installed app stay where they are.
            assert_eq!(Installed.target(&name), name.as_str());
            assert_eq!(
                Development.target(&name),
                format!(
                    "WorklogAssistant-dev/{}/demo.example.com:8443-2",
                    provider.as_str()
                )
            );
            for (own, other) in [(Installed, Development), (Development, Installed)] {
                assert_eq!(own.name(&own.target(&name)), Some(name.clone()));
                assert_eq!(own.name(&other.target(&name)), None);
                // `list` asks Windows for `<prefix>*`.
                assert!(!other.target(&name).starts_with(own.prefix()));
            }
        }
        assert_eq!(Development.name("WorklogAssistant-dev/bitbucket/x"), None);
        assert_eq!(Development.name("gh:github.com:"), None);
    }

    #[test]
    fn rejected_names_are_not_echoed() {
        let pasted_token = "ghp_ThisLooksLikeATokenPastedIntoTheWrongField";
        let err = CredentialName::parse(pasted_token).unwrap_err();
        assert!(!err.to_string().contains(pasted_token));
        assert!(!format!("{err:?}").contains(pasted_token));
    }
}
