//! Setting up a connection: cloud ID, sign-in with both token kinds, every error status,
//! time tracking and the access check.
#![expect(clippy::unwrap_used, reason = "tests fail loudly")]

mod common;

use common::*;
use serde_json::json;
use worklog_http::{HttpError, HttpResponse};
use worklog_jira::{
    JiraError, TokenKind, WaitPolicy, check_access, check_account, find_cloud_id,
    time_tracking_enabled,
};

#[test]
fn both_token_kinds_sign_in_at_their_own_address() {
    assert_eq!(classic().base(), "https://demo.atlassian.net");
    assert_eq!(
        scoped().base(),
        format!("https://api.atlassian.com/ex/jira/{CLOUD_ID}")
    );
    for (endpoint, kind) in [
        (classic(), TokenKind::Classic),
        (scoped(), TokenKind::Scoped),
    ] {
        let jira = FakeJira::new(&endpoint);
        let (account, _) = with_api(&jira, &endpoint, |api| {
            assert_eq!(api.token_kind(), kind);
            check_account(api)
        });
        let account = account.unwrap();
        assert_eq!(account.account_id, "5b10a2844c20165700ede21g");
        assert_eq!(account.display_name, "Mia");
        assert_eq!(jira.requests(), [MYSELF]);
        assert_eq!(*jira.signed.lock().unwrap(), [true]);
    }
}

#[test]
fn the_cloud_id_is_asked_for_without_the_token() {
    let find = |jira: &FakeJira| {
        find_cloud_id(jira, &site(), &FakeWaiter::default(), WaitPolicy::default())
    };
    let jira = FakeJira::at(SITE);
    jira.on("/_edge/tenant_info", ok(json!({ "cloudId": CLOUD_ID })));
    assert_eq!(find(&jira).unwrap().as_str(), CLOUD_ID);
    assert_eq!(*jira.signed.lock().unwrap(), [false], "no token is sent");

    // No such site, a page instead of JSON, and an ID that would change the address.
    let html = HttpResponse::new(200, Vec::new(), "<html>".to_owned());
    for answer in [
        status(404, &[]),
        html,
        ok(json!({ "cloudId": "../../evil" })),
        ok(json!({})),
    ] {
        jira.set("/_edge/tenant_info", answer);
        assert_eq!(find(&jira), Err(JiraError::CloudIdNotFound));
    }
    let offline = FakeJira::at(SITE);
    offline.fail("/_edge/tenant_info", HttpError::HostNotFound);
    assert_eq!(
        find(&offline),
        Err(JiraError::Http(HttpError::HostNotFound))
    );
}

#[test]
fn every_error_status_has_its_own_error() {
    for (code, expected, hint) in [
        (400, JiraError::BadRequest, "400"),
        (401, JiraError::Unauthorized, "may have expired"),
        (403, JiraError::Forbidden, "403"),
        (404, JiraError::NotFound, "404"),
        (410, JiraError::NotFound, "404"),
        (418, JiraError::UnexpectedStatus { status: 418 }, "418"),
        (500, JiraError::Server { status: 500 }, "500"),
        (503, JiraError::Server { status: 503 }, "503"),
    ] {
        let endpoint = classic();
        let jira = FakeJira::new(&endpoint);
        jira.on(CONFIGURATION, status(code, &[]));
        let (result, waits) = with_api(&jira, &endpoint, time_tracking_enabled);
        let err = result.unwrap_err();
        assert_eq!(err, expected, "{code}");
        assert!(err.to_string().contains(hint), "{err}");
        assert!(!err.to_string().contains("SECRET_RESPONSE_TEXT"));
        // Only server errors are tried again.
        let expected_waits: &[u64] = if code >= 500 { &[1, 2, 4] } else { &[] };
        assert_eq!(waits, expected_waits, "{code}");
        assert_eq!(jira.requests().len(), expected_waits.len() + 1);
    }
}

#[test]
fn a_wrong_address_is_not_a_missing_ticket() {
    let endpoint = scoped();
    let jira = FakeJira::at(endpoint.base());
    let (result, _) = with_api(&jira, &endpoint, check_account);
    assert_eq!(result, Err(JiraError::SiteNotFound));
}

#[test]
fn rate_limits_are_waited_out_within_the_budget() {
    let endpoint = classic();
    let on = json!({ "timeTrackingEnabled": true });
    // Retry-After, then X-RateLimit-Reset (ISO 8601), then neither.
    let jira = FakeJira::new(&endpoint);
    jira.on(CONFIGURATION, status(429, &[("Retry-After", "7")]))
        .on(
            CONFIGURATION,
            status(429, &[("X-RateLimit-Reset", "2026-12-19T12:00:27Z")]),
        )
        .on(CONFIGURATION, status(429, &[]))
        .on(CONFIGURATION, ok(on));
    let (result, waits) = with_api(&jira, &endpoint, time_tracking_enabled);
    assert_eq!(result, Ok(true));
    assert_eq!(waits, [7, 21, 60]);

    // Longer than the app waits: an error that says until when.
    let jira = FakeJira::new(&endpoint);
    jira.on(CONFIGURATION, status(429, &[("Retry-After", "1800")]));
    let (result, waits) = with_api(&jira, &endpoint, time_tracking_enabled);
    let err = result.unwrap_err();
    assert!(err.to_string().contains("12:30 UTC"), "{err}");
    assert_eq!(err.code(), "rate_limited");
    assert!(waits.is_empty());

    // Limited again and again: it gives up.
    let jira = FakeJira::new(&endpoint);
    jira.on(CONFIGURATION, status(429, &[("Retry-After", "1")]));
    let (result, waits) = with_api(&jira, &endpoint, time_tracking_enabled);
    assert!(matches!(result, Err(JiraError::RateLimited { .. })));
    assert_eq!(waits, [1, 1, 1]);
}

#[test]
fn dropped_connections_are_retried_and_certificates_are_not() {
    let endpoint = classic();
    let jira = FakeJira::new(&endpoint);
    jira.fail(CONFIGURATION, HttpError::Connection("reset".to_owned()))
        .fail(CONFIGURATION, HttpError::Timeout)
        .on(CONFIGURATION, ok(json!({ "timeTrackingEnabled": false })));
    let (result, waits) = with_api(&jira, &endpoint, time_tracking_enabled);
    assert_eq!(result, Ok(false));
    assert_eq!(waits, [1, 2]);

    let jira = FakeJira::new(&endpoint);
    let refused = HttpError::Certificate("unknown issuer".to_owned());
    jira.fail(CONFIGURATION, refused.clone());
    let (result, waits) = with_api(&jira, &endpoint, time_tracking_enabled);
    assert_eq!(result, Err(JiraError::Http(refused)));
    assert!(waits.is_empty());
}

#[test]
fn time_tracking_is_read_without_the_deprecated_field_too() {
    let endpoint = classic();
    for (body, expected) in [
        (json!({ "timeTrackingEnabled": true }), true),
        (json!({ "timeTrackingEnabled": false }), false),
        (
            json!({ "timeTrackingConfiguration": { "defaultUnit": "day" } }),
            true,
        ),
        (json!({ "votingEnabled": true }), false),
    ] {
        let jira = FakeJira::new(&endpoint);
        jira.on(CONFIGURATION, ok(body));
        let (result, _) = with_api(&jira, &endpoint, time_tracking_enabled);
        assert_eq!(result, Ok(expected));
    }
}

#[test]
fn the_access_check_tries_every_reading_request_once() {
    let endpoint = scoped();
    let jira = FakeJira::new(&endpoint);
    jira.on(CONFIGURATION, ok(json!({ "timeTrackingEnabled": true })))
        .on(&search(1, None), page(&issues(12, 13), Some("more")))
        .on(&issue_path("DEMO-12"), ok(issue("DEMO-12")));
    let (report, _) = with_api(&jira, &endpoint, |api| check_access(api, QUERY));
    let report = report.unwrap();
    assert_eq!(report.account.display_name, "Mia");
    assert_eq!(report.time_tracking, Some(true));
    assert_eq!(report.endpoints.len(), 4);
    assert!(report.endpoints.iter().all(|check| check.error.is_none()));
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    assert_eq!(
        jira.requests(),
        [
            MYSELF.to_owned(),
            CONFIGURATION.to_owned(),
            search(1, None),
            issue_path("DEMO-12")
        ]
    );
}

#[test]
fn the_access_check_warns_about_tokens_without_scopes_and_time_tracking_off() {
    let endpoint = classic();
    let jira = FakeJira::new(&endpoint);
    jira.on(CONFIGURATION, ok(json!({ "timeTrackingEnabled": false })))
        .on(&search(1, None), page(&[], None));
    let (report, _) = with_api(&jira, &endpoint, |api| check_access(api, QUERY));
    let report = report.unwrap();
    assert_eq!(report.warnings.len(), 2);
    assert!(report.warnings[0].contains("everything your Jira account can"));
    assert!(report.warnings[1].contains("Time tracking is switched off"));
    assert_eq!(report.endpoints.len(), 3, "no ticket to try");
}

#[test]
fn a_401_after_signing_in_names_the_missing_scope() {
    let endpoint = scoped();
    let jira = FakeJira::new(&endpoint);
    jira.on(CONFIGURATION, ok(json!({ "timeTrackingEnabled": true })))
        .on(&search(1, None), status(401, &[]));
    let (report, _) = with_api(&jira, &endpoint, |api| check_access(api, QUERY));
    let report = report.unwrap();
    let failed = report.endpoints.last().unwrap();
    let missing = JiraError::MissingScope {
        scope: "read:jira-work",
    };
    assert!(missing.to_string().contains("read:jira-work"));
    assert_eq!(failed.error, Some(missing));

    // A token without scopes has none to miss: it was revoked meanwhile.
    let endpoint = classic();
    let jira = FakeJira::new(&endpoint);
    jira.on(CONFIGURATION, status(401, &[]));
    let (report, _) = with_api(&jira, &endpoint, |api| check_access(api, QUERY));
    assert_eq!(report, Err(JiraError::Unauthorized));
}

#[test]
fn the_access_check_stops_on_a_rejected_token() {
    let endpoint = scoped();
    let jira = FakeJira::at(endpoint.base());
    jira.on(MYSELF, status(401, &[]));
    let (report, _) = with_api(&jira, &endpoint, |api| check_access(api, QUERY));
    assert_eq!(report, Err(JiraError::Unauthorized));
    assert_eq!(jira.requests(), [MYSELF]);
}
