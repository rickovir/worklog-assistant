//! Adding a connection: checking a token, listing the repositories it can see, and
//! checking each endpoint the sync uses against GitHub's permission header.

use worklog_credentials::Secret;
use worklog_evidence::{ProviderAccount, RemoteRepositoryKey};

use crate::api::GitHubApi;
use crate::convert;
use crate::error::{GitHubError, describe_permissions};
use crate::wire;

/// What kind of token was entered, from its documented prefix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    /// `github_pat_…`: can be limited to chosen repositories and read-only permissions.
    FineGrained,
    /// `ghp_…`: needs the `repo` scope for private repositories, which also allows writing.
    Classic,
    /// Anything else (OAuth or app tokens).
    Other,
}

impl TokenKind {
    /// Classifies a token by prefix. Only the prefix is looked at.
    #[must_use]
    pub fn of(token: &Secret) -> Self {
        let text = token.expose();
        if text.starts_with("github_pat_") {
            Self::FineGrained
        } else if text.starts_with("ghp_") {
            Self::Classic
        } else {
            Self::Other
        }
    }
}

/// Result of checking a token with `GET /user`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenCheck {
    /// The account the token belongs to.
    pub account: ProviderAccount,
    /// Fine-grained, classic or other.
    pub kind: TokenKind,
    /// Things you should change, in words.
    pub warnings: Vec<String>,
    /// Expiry as GitHub reports it (`github-authentication-token-expiration`).
    pub expires: Option<String>,
}

/// Scopes of a classic token that allow more than reading.
const WRITE_SCOPES: &[&str] = &[
    "repo",
    "public_repo",
    "delete_repo",
    "workflow",
    "write:org",
    "admin:org",
    "admin:repo_hook",
    "write:packages",
    "delete:packages",
    "admin:public_key",
    "admin:gpg_key",
    "user",
    "gist",
];

/// Checks a token: who it belongs to and whether it allows more than the app needs.
///
/// # Errors
/// [`GitHubError::Unauthorized`] for a rejected token, other request errors.
pub fn check_token(api: &GitHubApi<'_>, token: &Secret) -> Result<TokenCheck, GitHubError> {
    let response = api.get("/user")?;
    let user: wire::User = serde_json::from_str(response.body())
        .map_err(|_| GitHubError::Malformed { what: "account" })?;
    let account = ProviderAccount {
        user_id: user.id,
        login: user.login,
    };
    let kind = TokenKind::of(token);
    let mut warnings = Vec::new();
    match kind {
        TokenKind::FineGrained => {}
        TokenKind::Classic => warnings.push(
            "This is a classic token. Classic tokens cannot be limited to reading; a \
             fine-grained token with Pull requests: Read is safer."
                .to_owned(),
        ),
        TokenKind::Other => warnings.push(
            "This does not look like a personal access token. A fine-grained token with \
             Pull requests: Read is recommended."
                .to_owned(),
        ),
    }
    if let Some(scopes) = response.header("x-oauth-scopes") {
        let writes: Vec<&str> = scopes
            .split(',')
            .map(str::trim)
            .filter(|scope| WRITE_SCOPES.contains(scope))
            .collect();
        if !writes.is_empty() {
            warnings.push(format!(
                "The token also allows changes ({}). The app only reads, but a leaked token \
                 could do more.",
                writes.join(", ")
            ));
        }
    }
    Ok(TokenCheck {
        account,
        kind,
        warnings,
        expires: response
            .header("github-authentication-token-expiration")
            .map(str::to_owned),
    })
}

/// A repository the token can see.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisibleRepository {
    /// Its key.
    pub key: RemoteRepositoryKey,
    /// Private.
    pub private: bool,
    /// A fork.
    pub fork: bool,
}

/// Repositories the token can see (`GET /user/repos`), up to 1,000, and whether that
/// was all of them.
///
/// # Errors
/// Request errors.
pub fn visible_repositories(
    api: &GitHubApi<'_>,
) -> Result<(Vec<VisibleRepository>, bool), GitHubError> {
    let listing =
        api.list::<wire::ListedRepository>("/user/repos?per_page=100&sort=full_name", 10, |_| {
            true
        })?;
    let repositories = listing
        .items
        .into_iter()
        .filter_map(|repo| {
            Some(VisibleRepository {
                key: convert::repository_key(&repo.html_url).ok()?,
                private: repo.private,
                fork: repo.fork,
            })
        })
        .collect();
    Ok((repositories, listing.complete))
}

/// One endpoint's answer during an access check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndpointCheck {
    /// The endpoint, as documented (`GET /repos/{owner}/{repo}/pulls`).
    pub endpoint: &'static str,
    /// What the sync uses it for.
    pub purpose: &'static str,
    /// Whether the token may use it.
    pub allowed: bool,
    /// The permission GitHub says the endpoint accepts (`X-Accepted-GitHub-Permissions`),
    /// in words, when GitHub sent it.
    pub accepted_permissions: Option<String>,
    /// Error code when not allowed.
    pub error_code: Option<String>,
    /// Explanation when not allowed.
    pub error_detail: Option<String>,
}

/// Calls every endpoint the sync uses once (one item per page) for a repository and
/// reports, per endpoint, whether the token may use it and the permission GitHub names
/// for it. Nothing is stored. This is how the permissions in ADR-0015 are confirmed
/// against the real API with your own token.
///
/// # Errors
/// [`GitHubError::Unauthorized`] or network errors that make the check meaningless.
pub fn check_access(
    api: &GitHubApi<'_>,
    repository: &RemoteRepositoryKey,
) -> Result<Vec<EndpointCheck>, GitHubError> {
    let path = repository.path();
    let mut checks = Vec::new();
    let mut probe = |endpoint: &'static str, purpose: &'static str, url: String| {
        let result = api.get(&url);
        let check = match &result {
            Ok(response) => EndpointCheck {
                endpoint,
                purpose,
                allowed: true,
                accepted_permissions: response
                    .header("x-accepted-github-permissions")
                    .map(describe_permissions),
                error_code: None,
                error_detail: None,
            },
            Err(err) => EndpointCheck {
                endpoint,
                purpose,
                allowed: false,
                accepted_permissions: match err {
                    GitHubError::MissingPermission { needed } => Some(needed.clone()),
                    _ => None,
                },
                error_code: Some(err.code().to_owned()),
                error_detail: Some(err.to_string()),
            },
        };
        checks.push(check);
        result
    };
    let repo = probe(
        "GET /repos/{owner}/{repo}",
        "repository id, name and fork parent",
        format!("/repos/{path}"),
    );
    if let Err(err @ (GitHubError::Unauthorized | GitHubError::Http(_))) = repo {
        return Err(err);
    }
    let pulls = probe(
        "GET /repos/{owner}/{repo}/pulls",
        "pull requests",
        format!("/repos/{path}/pulls?state=all&per_page=1"),
    );
    let number = pulls
        .ok()
        .and_then(|response| serde_json::from_str::<Vec<serde_json::Value>>(response.body()).ok())
        .and_then(|list| list.first().and_then(|pr| pr.get("number")?.as_u64()));
    if let Some(n) = number {
        for (endpoint, purpose, url) in [
            (
                "GET /repos/{owner}/{repo}/pulls/{pull_number}/reviews",
                "submitted reviews",
                format!("/repos/{path}/pulls/{n}/reviews?per_page=1"),
            ),
            (
                "GET /repos/{owner}/{repo}/pulls/{pull_number}/comments",
                "comments on the diff",
                format!("/repos/{path}/pulls/{n}/comments?per_page=1"),
            ),
            (
                "GET /repos/{owner}/{repo}/issues/{issue_number}/comments",
                "conversation comments",
                format!("/repos/{path}/issues/{n}/comments?per_page=1"),
            ),
            (
                "GET /repos/{owner}/{repo}/issues/{issue_number}/timeline",
                "review requests",
                format!("/repos/{path}/issues/{n}/timeline?per_page=1"),
            ),
            (
                "GET /repos/{owner}/{repo}/pulls/{pull_number}/commits",
                "which commits of a pull request are yours",
                format!("/repos/{path}/pulls/{n}/commits?per_page=1"),
            ),
        ] {
            let _ = probe(endpoint, purpose, url);
        }
    }
    Ok(checks)
}
