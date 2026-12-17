//! Setting up a connection: token check, visible repositories and the access check.
#![expect(clippy::unwrap_used, reason = "tests fail loudly")]

mod common;

use common::*;
use serde_json::json;
use worklog_credentials::Secret;
use worklog_github::{
    GitHubApi, GitHubError, TokenKind, WaitPolicy, check_access, check_token, visible_repositories,
};
use worklog_http::HttpResponse;

fn token(text: &str) -> Secret {
    Secret::new(text.to_owned()).unwrap()
}

fn with_api<T>(github: &FakeGitHub, f: impl FnOnce(&GitHubApi<'_>) -> T) -> T {
    let waiter = FakeWaiter::default();
    let secret = token(TOKEN);
    let api = GitHubApi::new(github, &secret, &waiter, WaitPolicy::default());
    f(&api)
}

#[test]
fn a_fine_grained_token_names_its_account_without_warnings() {
    let github = FakeGitHub::default();
    github.on(
        "/user",
        HttpResponse::new(
            200,
            vec![(
                "github-authentication-token-expiration".to_owned(),
                "2027-03-01 00:00:00 UTC".to_owned(),
            )],
            user(ME).to_string(),
        ),
    );
    let check = with_api(&github, |api| check_token(api, &token(TOKEN))).unwrap();
    assert_eq!(
        (check.account.user_id, check.account.login.as_str()),
        (ME, "me")
    );
    assert_eq!(check.kind, TokenKind::FineGrained);
    assert!(check.warnings.is_empty());
    assert_eq!(check.expires.as_deref(), Some("2027-03-01 00:00:00 UTC"));
}

#[test]
fn a_classic_token_with_write_scopes_is_warned_about() {
    let github = FakeGitHub::default();
    github.on(
        "/user",
        HttpResponse::new(
            200,
            vec![("x-oauth-scopes".to_owned(), "repo, read:org".to_owned())],
            user(ME).to_string(),
        ),
    );
    let check = with_api(&github, |api| check_token(api, &token("ghp_classic"))).unwrap();
    assert_eq!(check.kind, TokenKind::Classic);
    assert_eq!(check.warnings.len(), 2);
    assert!(check.warnings[1].contains("repo"));
    assert!(!check.warnings[1].contains("read:org"));
}

#[test]
fn a_rejected_token_is_reported_as_such() {
    let github = FakeGitHub::default();
    github.on("/user", status(401, &[], "Bad credentials"));
    let err = with_api(&github, |api| check_token(api, &token(TOKEN))).unwrap_err();
    assert!(matches!(err, GitHubError::Unauthorized));
    assert!(err.to_string().to_lowercase().contains("token"));
}

#[test]
fn visible_repositories_are_paged_and_keyed() {
    let github = FakeGitHub::default();
    let next = "/user/repos?per_page=100&sort=full_name&page=2";
    github.on(
        "/user/repos?per_page=100&sort=full_name",
        page(
            json!([{ "html_url": "https://github.com/acme/app", "private": true, "fork": false }]),
            Some(next),
        ),
    );
    github.on(
        next,
        page(
            json!([{ "html_url": "https://github.com/me/fork", "private": false, "fork": true }]),
            None,
        ),
    );
    let (repos, complete) = with_api(&github, visible_repositories).unwrap();
    assert!(complete);
    assert_eq!(repos.len(), 2);
    assert_eq!(repos[0].key, key("acme/app"));
    assert!(repos[0].private && !repos[0].fork);
    assert!(repos[1].fork);
}

#[test]
fn the_access_check_reports_each_endpoint_and_its_permission() {
    let github = FakeGitHub::default();
    let path = "acme/app";
    let with_perm = |perm: &str, body: serde_json::Value| {
        HttpResponse::new(
            200,
            vec![("x-accepted-github-permissions".to_owned(), perm.to_owned())],
            body.to_string(),
        )
    };
    github.on(
        &format!("/repos/{path}"),
        with_perm("metadata=read", json!({})),
    );
    github.on(
        &format!("/repos/{path}/pulls?state=all&per_page=1"),
        with_perm("pull_requests=read", json!([{ "number": 9 }])),
    );
    for what in ["reviews", "comments", "commits"] {
        github.on(
            &format!("/repos/{path}/pulls/9/{what}?per_page=1"),
            with_perm("pull_requests=read", json!([])),
        );
    }
    github.on(
        &format!("/repos/{path}/issues/9/comments?per_page=1"),
        with_perm("issues=read; pull_requests=read", json!([])),
    );
    github.on(
        &format!("/repos/{path}/issues/9/timeline?per_page=1"),
        status(
            403,
            &[(
                "x-accepted-github-permissions",
                "issues=read; pull_requests=read",
            )],
            "Resource not accessible by personal access token",
        ),
    );
    let checks = with_api(&github, |api| check_access(api, &key(path))).unwrap();
    assert_eq!(checks.len(), 7);
    assert_eq!(
        checks.iter().filter(|c| !c.allowed).count(),
        1,
        "{checks:?}"
    );
    assert_eq!(
        checks[1].accepted_permissions.as_deref(),
        Some("Pull requests: Read")
    );
    let timeline = checks
        .iter()
        .find(|c| c.endpoint.ends_with("/timeline"))
        .unwrap();
    assert!(!timeline.allowed);
    assert_eq!(timeline.error_code.as_deref(), Some("missing_permission"));
    assert_eq!(
        timeline.accepted_permissions.as_deref(),
        Some("Issues: Read or Pull requests: Read")
    );
    // Nothing but GET requests to the API, one item per page.
    assert!(
        github
            .requests
            .lock()
            .unwrap()
            .iter()
            .skip(1)
            .all(|r| r.contains("per_page=1"))
    );
}

#[test]
fn the_access_check_stops_on_a_rejected_token() {
    let github = FakeGitHub::default();
    github.on("/repos/acme/app", status(401, &[], "Bad credentials"));
    let err = with_api(&github, |api| check_access(api, &key("acme/app"))).unwrap_err();
    assert!(matches!(err, GitHubError::Unauthorized));
}
