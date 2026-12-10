//! Adding a connection: checking a token and the instance, listing the projects you are
//! a member of, and checking each endpoint the sync uses.

use worklog_credentials::Secret;
use worklog_evidence::{GitLabInstance, ProviderAccount, RemoteRepositoryKey};

use crate::api::{GitLabApi, project_id_path};
use crate::convert;
use crate::error::GitLabError;
use crate::wire;

/// The scope the connector needs.
pub const REQUIRED_SCOPE: &str = "read_api";

/// Scopes that allow more than reading (`api` includes writing).
const WRITE_SCOPES: &[&str] = &[
    "api",
    "write_repository",
    "write_registry",
    "write_virtual_registry",
    "sudo",
    "admin_mode",
    "create_runner",
    "manage_runner",
    "k8s_proxy",
    "ai_features",
    "self_rotate",
];

/// Result of checking a token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenCheck {
    /// The account the token belongs to.
    pub account: ProviderAccount,
    /// The token's scopes, when GitLab said (15.5 and later).
    pub scopes: Option<Vec<String>>,
    /// Expiry date, when GitLab said.
    pub expires: Option<String>,
    /// The instance's version (`19.5.8-ee`), when it said.
    pub version: Option<String>,
    /// Things you should change, in words.
    pub warnings: Vec<String>,
}

fn not_gitlab(err: GitLabError) -> GitLabError {
    match err {
        GitLabError::NotFound | GitLabError::Malformed { .. } => GitLabError::NotGitLab,
        other => other,
    }
}

/// Checks a token against an instance: who it belongs to, its scopes and the version.
/// A token whose scopes GitLab lists without `read_api` (or `api`) is refused, because
/// every sync would fail.
///
/// # Errors
/// [`GitLabError::Unauthorized`], [`GitLabError::InsufficientScope`],
/// [`GitLabError::NotGitLab`] when the address has no GitLab API, other request errors.
pub fn check_token(api: &GitLabApi<'_>, token: &Secret) -> Result<TokenCheck, GitLabError> {
    let user: wire::User = api.get_json("/user").map_err(not_gitlab)?;
    let account = ProviderAccount {
        user_id: user.id,
        login: user.username,
    };
    let mut warnings = Vec::new();
    if !token.expose().starts_with("glpat-") {
        warnings.push(
            "This does not look like a personal access token (glpat-…). A personal access \
             token with only the read_api scope is recommended."
                .to_owned(),
        );
    }
    let info = match api.get_json::<wire::TokenInfo>("/personal_access_tokens/self") {
        Ok(info) => Some(info),
        Err(GitLabError::Http(err)) => return Err(GitLabError::Http(err)),
        Err(_) => {
            warnings.push(
                "GitLab did not say which scopes the token has (older versions do not). Make \
                 sure it has only read_api."
                    .to_owned(),
            );
            None
        }
    };
    if let Some(info) = &info {
        let has = |scope: &str| info.scopes.iter().any(|s| s == scope);
        if !has(REQUIRED_SCOPE) && !has("api") {
            return Err(GitLabError::InsufficientScope);
        }
        let writes: Vec<&str> = info
            .scopes
            .iter()
            .map(String::as_str)
            .filter(|scope| WRITE_SCOPES.contains(scope) || scope.starts_with("write_"))
            .collect();
        if !writes.is_empty() {
            warnings.push(format!(
                "The token also allows changes ({}). The app only reads; a token with only \
                 read_api is safer.",
                writes.join(", ")
            ));
        }
    }
    let version = api
        .get_json::<wire::Metadata>("/metadata")
        .or_else(|_| api.get_json::<wire::Metadata>("/version"))
        .ok()
        .map(|m| m.version);
    Ok(TokenCheck {
        account,
        scopes: info.as_ref().map(|i| i.scopes.clone()),
        expires: info.and_then(|i| i.expires_at),
        version,
        warnings,
    })
}

/// A project you are a member of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisibleProject {
    /// Its key.
    pub key: RemoteRepositoryKey,
    /// Archived.
    pub archived: bool,
}

/// Projects you are a member of (`GET /projects?membership=true&simple=true`), up to
/// 1,000, and whether that was all of them.
///
/// # Errors
/// Request errors.
pub fn visible_projects(api: &GitLabApi<'_>) -> Result<(Vec<VisibleProject>, bool), GitLabError> {
    let listing = api.list::<wire::ListedProject>(
        "/projects?membership=true&simple=true&order_by=path&sort=asc&per_page=100",
        10,
        |_| true,
    )?;
    let instance: &GitLabInstance = api.instance();
    let projects = listing
        .items
        .into_iter()
        .filter_map(|project| {
            Some(VisibleProject {
                key: convert::project_key(instance, &project.web_url).ok()?,
                archived: project.archived.unwrap_or(false),
            })
        })
        .collect();
    Ok((projects, listing.complete))
}

/// One endpoint's answer during an access check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndpointCheck {
    /// The endpoint, as documented (`GET /projects/:id/merge_requests`).
    pub endpoint: &'static str,
    /// What the sync uses it for.
    pub purpose: &'static str,
    /// Whether the token may use it.
    pub allowed: bool,
    /// Error code when not allowed.
    pub error_code: Option<String>,
    /// Explanation when not allowed.
    pub error_detail: Option<String>,
}

/// Calls every endpoint the sync uses once (one item per page) for a project and reports
/// whether each answered. Nothing is stored. Approvals answer 404 or 403 on editions or
/// roles without them; the sync then records no approvals and says so.
///
/// # Errors
/// [`GitLabError::Unauthorized`] or network errors that make the check meaningless.
pub fn check_access(
    api: &GitLabApi<'_>,
    project: &RemoteRepositoryKey,
) -> Result<Vec<EndpointCheck>, GitLabError> {
    let mut checks = Vec::new();
    let mut probe = |endpoint: &'static str, purpose: &'static str, url: String| {
        let result = api.get(&url);
        checks.push(match &result {
            Ok(_) => EndpointCheck {
                endpoint,
                purpose,
                allowed: true,
                error_code: None,
                error_detail: None,
            },
            Err(err) => EndpointCheck {
                endpoint,
                purpose,
                allowed: false,
                error_code: Some(err.code().to_owned()),
                error_detail: Some(err.to_string()),
            },
        });
        result
    };
    let Some(id_path) = project_id_path(api.instance(), project) else {
        return Err(GitLabError::Malformed {
            what: "project not on this GitLab instance",
        });
    };
    let found = probe(
        "GET /projects/:id",
        "project id, path and fork parent",
        format!("/projects/{id_path}"),
    );
    let id = match found {
        Ok(response) => serde_json::from_str::<wire::Project>(response.body())
            .ok()
            .map(|p| p.id),
        Err(err @ (GitLabError::Unauthorized | GitLabError::Http(_))) => return Err(err),
        Err(_) => None,
    };
    let Some(id) = id else {
        return Ok(checks);
    };
    let listed = probe(
        "GET /projects/:id/merge_requests",
        "merge requests, authors and requested reviewers",
        format!("/projects/{id}/merge_requests?state=all&per_page=1"),
    );
    let iid = listed
        .ok()
        .and_then(|response| serde_json::from_str::<Vec<serde_json::Value>>(response.body()).ok())
        .and_then(|list| list.first().and_then(|mr| mr.get("iid")?.as_u64()));
    if let Some(iid) = iid {
        for (endpoint, purpose, url) in [
            (
                "GET /projects/:id/merge_requests/:iid/discussions",
                "comments, and approval history from system notes",
                format!("/projects/{id}/merge_requests/{iid}/discussions?per_page=1"),
            ),
            (
                "GET /projects/:id/merge_requests/:iid/approvals",
                "current approvals",
                format!("/projects/{id}/merge_requests/{iid}/approvals"),
            ),
            (
                "GET /projects/:id/merge_requests/:iid/commits",
                "which commits of a merge request are yours",
                format!("/projects/{id}/merge_requests/{iid}/commits?per_page=1"),
            ),
        ] {
            let _ = probe(endpoint, purpose, url);
        }
    }
    Ok(checks)
}
