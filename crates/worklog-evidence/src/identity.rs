//! Who "you" are (ADR-0008): Git email identities for commits, and provider accounts for
//! GitHub and GitLab items.

use serde::{Deserialize, Serialize};

use crate::error::EvidenceError;
use crate::evidence::{Actor, OtherPerson};
use crate::git::Email;
use crate::repository::LocalCloneId;

/// Where one of your email identities came from. Shown next to the identity so you can
/// see why a commit was attributed to you.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "type")]
pub enum IdentitySource {
    /// `git config --global --get-all user.email`.
    GlobalGitConfig,
    /// The effective or local `user.email` of one clone (follows `includeIf`).
    RepositoryGitConfig {
        /// The clone it was read from.
        clone: LocalCloneId,
    },
    /// A GitHub no-reply address built from your account id and login.
    GitHubNoReply,
    /// The `commit_email` or `email` of your GitLab profile on one instance.
    GitLabProfile {
        /// Instance key ([`crate::GitLabInstance::key`]).
        instance: String,
    },
    /// Added by hand.
    Manual,
}

/// One of your email addresses, with its source and whether it is switched on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmailIdentity {
    /// The address (lowercase).
    pub email: Email,
    /// Where it came from.
    pub source: IdentitySource,
    /// Switched-off identities never match.
    pub enabled: bool,
}

text_enum!(
    /// Whether a commit was authored by you.
    Authorship {
        /// The author email matches one of your enabled identities.
        SelfAuthored => "self_authored",
        /// Anyone else, including commits you only committed (cherry-picks, rebases of
        /// other people's work).
        OtherAuthored => "other_authored",
    }
);

/// Your email identities. A commit is yours when its **author** email matches an enabled
/// identity, case-insensitively. The committer is never considered. An enabled identity
/// counts in every repository, whatever its source.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct IdentitySet {
    identities: Vec<EmailIdentity>,
}

impl IdentitySet {
    /// Builds the set from every discovered and manual identity.
    #[must_use]
    pub fn new(identities: Vec<EmailIdentity>) -> Self {
        Self { identities }
    }

    /// All identities, enabled or not.
    #[must_use]
    pub fn identities(&self) -> &[EmailIdentity] {
        &self.identities
    }

    /// Classifies a commit by its author email only. An unparsable author email (Git
    /// accepts almost anything) is never yours.
    #[must_use]
    pub fn classify_author(&self, author_email: &str) -> Authorship {
        let Ok(email) = Email::parse(author_email) else {
            return Authorship::OtherAuthored;
        };
        if self
            .identities
            .iter()
            .any(|identity| identity.enabled && identity.email == email)
        {
            Authorship::SelfAuthored
        } else {
            Authorship::OtherAuthored
        }
    }
}

/// Both GitHub no-reply address formats for an account:
/// `ID+LOGIN@users.noreply.github.com` and the older `LOGIN@users.noreply.github.com`.
///
/// # Errors
/// [`EvidenceError::InvalidLogin`] for an empty login or one with whitespace or `@`.
pub fn github_noreply_emails(user_id: u64, login: &str) -> Result<[Email; 2], EvidenceError> {
    let login = validate_login(login)?;
    Ok([
        Email::parse(&format!("{user_id}+{login}@users.noreply.github.com"))?,
        Email::parse(&format!("{login}@users.noreply.github.com"))?,
    ])
}

/// Rejects logins that are empty, contain whitespace, or contain `@` (an email address
/// must never be recorded as someone's login).
pub(crate) fn validate_login(login: &str) -> Result<&str, EvidenceError> {
    let login = login.trim();
    if login.is_empty() || login.contains('@') || login.chars().any(char::is_whitespace) {
        return Err(EvidenceError::InvalidLogin);
    }
    Ok(login)
}

/// Your account on one provider instance (GitHub, or one GitLab instance).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderAccount {
    /// Your numeric user id on that instance.
    pub user_id: u64,
    /// Your login on that instance.
    pub login: String,
}

impl ProviderAccount {
    /// The actor for an item created by `user_id` (with an optional `login`) on the same
    /// instance: [`Actor::Me`] when the id is yours, otherwise another person recorded by
    /// login and id only.
    ///
    /// # Errors
    /// [`EvidenceError::InvalidLogin`] when another person's login is malformed.
    pub fn actor(&self, user_id: u64, login: Option<&str>) -> Result<Actor, EvidenceError> {
        if user_id == self.user_id {
            return Ok(Actor::Me);
        }
        Ok(Actor::Other(OtherPerson::new(login, Some(user_id))?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity(email: &str, source: IdentitySource, enabled: bool) -> EmailIdentity {
        EmailIdentity {
            email: Email::parse(email).unwrap(),
            source,
            enabled,
        }
    }

    fn identities() -> IdentitySet {
        let [noreply_id, noreply_legacy] = github_noreply_emails(42, "me").unwrap();
        IdentitySet::new(vec![
            identity("me@home.example", IdentitySource::GlobalGitConfig, true),
            identity(
                "me@work.example",
                IdentitySource::RepositoryGitConfig {
                    clone: LocalCloneId::from_worktree_path("C:\\work\\app").unwrap(),
                },
                true,
            ),
            EmailIdentity {
                email: noreply_id,
                source: IdentitySource::GitHubNoReply,
                enabled: true,
            },
            EmailIdentity {
                email: noreply_legacy,
                source: IdentitySource::GitHubNoReply,
                enabled: true,
            },
            identity(
                "me@gitlab.example",
                IdentitySource::GitLabProfile {
                    instance: "scm.example.com".to_owned(),
                },
                true,
            ),
            identity("old@former.example", IdentitySource::Manual, false),
        ])
    }

    #[test]
    fn every_enabled_identity_source_matches_case_insensitively() {
        let set = identities();
        for email in [
            "ME@home.example",
            "me@work.example",
            "42+me@users.noreply.github.com",
            "me@users.noreply.github.com",
            "Me@GitLab.example",
        ] {
            assert_eq!(
                set.classify_author(email),
                Authorship::SelfAuthored,
                "{email}"
            );
        }
    }

    #[test]
    fn disabled_unknown_and_malformed_authors_are_not_mine() {
        let set = identities();
        for email in [
            "old@former.example",
            "colleague@work.example",
            "",
            "<>",
            "not-an-email",
        ] {
            assert_eq!(
                set.classify_author(email),
                Authorship::OtherAuthored,
                "{email}"
            );
        }
    }

    #[test]
    fn noreply_addresses_follow_both_github_formats() {
        let [a, b] = github_noreply_emails(123, "Octo-Cat").unwrap();
        assert_eq!(a.as_str(), "123+octo-cat@users.noreply.github.com");
        assert_eq!(b.as_str(), "octo-cat@users.noreply.github.com");
        assert!(github_noreply_emails(1, "a@b").is_err());
        assert!(github_noreply_emails(1, " ").is_err());
    }

    #[test]
    fn provider_actor_is_me_only_by_user_id() {
        let me = ProviderAccount {
            user_id: 7,
            login: "me".to_owned(),
        };
        assert_eq!(me.actor(7, Some("renamed-me")).unwrap(), Actor::Me);
        let other = me.actor(8, Some("me")).unwrap();
        assert!(
            matches!(other, Actor::Other(_)),
            "same login, different id is someone else"
        );
        assert_eq!(me.actor(9, Some("x@y.z")), Err(EvidenceError::InvalidLogin));
    }
}
