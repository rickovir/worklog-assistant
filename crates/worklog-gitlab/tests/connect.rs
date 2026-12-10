//! Connection set-up against a scripted instance: token checks across versions, scope
//! warnings, wrong addresses, visible projects and the access check.
#![expect(clippy::unwrap_used, reason = "tests fail loudly")]

mod common;

use common::*;
use serde_json::json;
use worklog_credentials::Secret;
use worklog_gitlab::{
    GitLabApi, GitLabError, WaitPolicy, check_access, check_token, visible_projects,
};

fn with_api<T>(world: &World, token: &str, f: impl FnOnce(&GitLabApi<'_>, &Secret) -> T) -> T {
    let token = Secret::new(token.to_owned()).unwrap();
    let api = GitLabApi::new(
        &world.gitlab,
        &instance(),
        &token,
        &world.waiter,
        WaitPolicy::default(),
    );
    f(&api, &token)
}

fn scopes(world: &World, scopes: &[&str]) {
    world.gitlab.set(
        "/personal_access_tokens/self",
        ok(
            json!({ "id": 1, "name": "worklog", "scopes": scopes, "active": true,
                   "revoked": false, "expires_at": "2027-03-01", "user_id": ME }),
        ),
    );
}

#[test]
fn a_read_api_token_is_accepted_without_warnings() {
    let world = World::new();
    scopes(&world, &["read_api"]);
    let check = with_api(&world, TOKEN, check_token).unwrap();
    assert_eq!(check.account.user_id, ME);
    assert_eq!(check.account.login, "me");
    assert_eq!(check.version.as_deref(), Some("19.5.8-ee"));
    assert_eq!(check.expires.as_deref(), Some("2027-03-01"));
    assert!(check.warnings.is_empty(), "{:?}", check.warnings);
}

#[test]
fn write_scopes_and_other_token_kinds_are_warned_about() {
    let world = World::new();
    scopes(&world, &["api", "read_api", "write_repository"]);
    let check = with_api(&world, "not-a-pat-token", check_token).unwrap();
    assert_eq!(check.warnings.len(), 2, "{:?}", check.warnings);
    assert!(check.warnings[1].contains("api, write_repository"));
}

#[test]
fn a_token_without_read_api_is_refused() {
    let world = World::new();
    scopes(&world, &["read_user", "read_repository"]);
    let err = with_api(&world, TOKEN, check_token).unwrap_err();
    assert!(matches!(err, GitLabError::InsufficientScope));
    assert!(err.to_string().contains("read_api"));
}

#[test]
fn older_versions_without_scope_or_metadata_endpoints_still_connect() {
    let world = World::new();
    // No /personal_access_tokens/self route (404), no /metadata.
    world.gitlab.set(
        "/metadata",
        status(404, &[], json!({ "message": "404 Not Found" })),
    );
    world.gitlab.on(
        "/version",
        ok(json!({ "version": "14.10.5", "revision": "x" })),
    );
    let check = with_api(&world, TOKEN, check_token).unwrap();
    assert_eq!(check.scopes, None);
    assert_eq!(check.version.as_deref(), Some("14.10.5"));
    assert!(check.warnings[0].contains("scopes"));
}

#[test]
fn a_wrong_address_or_rejected_token_is_explained() {
    let world = World::new();
    world.gitlab.set(
        "/user",
        status(404, &[], json!({ "message": "404 Not Found" })),
    );
    let err = with_api(&world, TOKEN, check_token).unwrap_err();
    assert!(matches!(err, GitLabError::NotGitLab), "{err:?}");
    // A sign-in page instead of JSON.
    world.gitlab.set(
        "/user",
        worklog_http::HttpResponse::new(200, vec![], "<html>Sign in</html>".to_owned()),
    );
    let err = with_api(&world, TOKEN, check_token).unwrap_err();
    assert!(matches!(err, GitLabError::NotGitLab), "{err:?}");
    world.gitlab.set(
        "/user",
        status(401, &[], json!({ "message": "401 Unauthorized" })),
    );
    let err = with_api(&world, TOKEN, check_token).unwrap_err();
    assert!(matches!(err, GitLabError::Unauthorized));
}

#[test]
fn visible_projects_follow_pages_and_stay_on_the_instance() {
    let world = World::new();
    let list = "/projects?membership=true&simple=true&order_by=path&sort=asc&per_page=100";
    world.gitlab.on(
        list,
        page(
            json!([
                { "id": 1, "web_url": format!("{BASE}/acme/app"), "archived": false },
                { "id": 2, "web_url": "https://elsewhere.example/acme/app" }
            ]),
            Some(2),
        ),
    );
    world.gitlab.on(
        &format!("{list}&page=2"),
        page(
            json!([{ "id": 3, "web_url": format!("{BASE}/acme/old"), "archived": true }]),
            None,
        ),
    );
    let (projects, complete) = with_api(&world, TOKEN, |api, _| visible_projects(api)).unwrap();
    assert!(complete);
    assert_eq!(projects.len(), 2, "the off-instance address is dropped");
    assert_eq!(projects[0].key, key("acme/app"));
    assert!(projects[1].archived);
}

#[test]
fn the_access_check_calls_each_sync_endpoint_once_and_stores_nothing() {
    let world = World::new();
    world.gitlab.on(
        &format!("/projects/{PROJECT_ID}/merge_requests?state=all&per_page=1"),
        ok(json!([mr(1001, 1, COLLEAGUE, &hours_ago(1), &[])])),
    );
    let base = format!("/projects/{PROJECT_ID}/merge_requests/1");
    world
        .gitlab
        .on(&format!("{base}/discussions?per_page=1"), ok(json!([])));
    world.gitlab.on(
        &format!("{base}/approvals"),
        status(403, &[], json!({ "message": "403 Forbidden" })),
    );
    world
        .gitlab
        .on(&format!("{base}/commits?per_page=1"), ok(json!([])));
    let checks = with_api(&world, TOKEN, |api, _| check_access(api, &key(PROJECT))).unwrap();
    assert_eq!(checks.len(), 5);
    let denied: Vec<_> = checks.iter().filter(|c| !c.allowed).collect();
    assert_eq!(denied.len(), 1);
    assert_eq!(
        denied[0].endpoint,
        "GET /projects/:id/merge_requests/:iid/approvals"
    );
    assert_eq!(denied[0].error_code.as_deref(), Some("forbidden"));
    assert!(world.evidence().is_empty());
}
