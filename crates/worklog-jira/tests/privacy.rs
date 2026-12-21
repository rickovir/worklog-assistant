//! What never reaches logs, `Debug` output or errors: the token, the email address, the
//! query, ticket titles, comments and response bodies. And that the crate writes worklogs
//! only.
//!
//! One test captures logs in this binary: tracing caches per-callsite interest, so a test
//! running in parallel without a subscriber could otherwise hide events from this one's.
#![expect(clippy::unwrap_used, reason = "tests fail loudly")]

mod common;

use std::io::Write;
use std::sync::{Arc, Mutex};

use common::*;
use serde_json::json;
use worklog_http::HttpError;
use worklog_jira::{
    NewWorklog, check_access, find_ticket, list_tickets, post_worklog, remove_worklog,
};

#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn secrets_and_contents_never_reach_logs_debug_or_errors() {
    let captured = Captured::default();
    let writer = captured.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();

    let mut diagnostics = String::new();
    tracing::subscriber::with_default(subscriber, || {
        let endpoint = scoped();
        let jira = FakeJira::new(&endpoint);
        jira.on(CONFIGURATION, status(429, &[("Retry-After", "1")]))
            .on(CONFIGURATION, ok(json!({ "timeTrackingEnabled": true })))
            .on(&search(1, None), status(500, &[]))
            .on(&search(1, None), page(&issues(12, 13), None))
            .on(&issue_path("DEMO-12"), status(403, &[]))
            .on(&search(100, None), status(400, &[]))
            .on(&issue_path("DEMO-5"), status(401, &[]))
            .fail(&issue_path("DEMO-6"), HttpError::HostNotFound);
        with_api(&jira, &endpoint, |api| {
            let report = check_access(api, QUERY).unwrap();
            for check in &report.endpoints {
                diagnostics.push_str(&format!("{check:?} "));
            }
            let list = list_tickets(api, QUERY).unwrap_err();
            let scope = find_ticket(api, "DEMO-5").unwrap_err();
            let offline = find_ticket(api, "DEMO-6").unwrap_err();
            for err in [list, scope, offline] {
                diagnostics.push_str(&format!("{err} {err:?} "));
            }
            let writer = FakeWriter::new(
                &endpoint,
                [
                    Ok(status(429, &[("Retry-After", "1")])),
                    Ok(status(400, &[])),
                    Ok(status(500, &[])),
                    Err(HttpError::Timeout),
                    Ok(status(400, &[])),
                    Ok(status(404, &[])),
                    Err(HttpError::Timeout),
                ],
            );
            let new = NewWorklog {
                issue_key: "DEMO-12",
                started: "2026-01-05T09:02:00.000+0700",
                seconds: 3600,
                comment: "SECRET_COMMENT",
                post_id: "SECRET_POST_ID",
            };
            for _ in 0..3 {
                let err = post_worklog(api, &writer, &new).unwrap_err();
                diagnostics.push_str(&format!("{err:?} "));
            }
            for _ in 0..3 {
                let err = remove_worklog(api, &writer, "DEMO-12", "987654").unwrap_err();
                diagnostics.push_str(&format!("{err:?} "));
            }
            diagnostics.push_str(&format!("{new:?} {api:?}"));
        });
    });

    let logs = String::from_utf8(captured.0.lock().unwrap().clone()).unwrap();
    assert!(logs.contains("Jira request failed"), "{logs}");
    for expected in [
        "waiting for the Jira rate limit",
        "Jira refused a worklog",
        "a worklog was not confirmed",
        "no answer to a worklog",
    ] {
        assert!(logs.contains(expected), "{expected}: {logs}");
    }
    assert!(diagnostics.contains("JiraApi"), "{diagnostics}");
    for hidden in [
        TOKEN,
        EMAIL,
        "jql=",
        "project",
        "Summary of",
        "SECRET_RESPONSE_TEXT",
        "SECRET_COMMENT",
        "SECRET_POST_ID",
        "987654",
        "DEMO-",
        "atlassian",
    ] {
        assert!(!logs.contains(hidden), "logs contain {hidden:?}: {logs}");
        assert!(!diagnostics.contains(hidden), "{hidden:?}: {diagnostics}");
    }
}

/// The only writes are a single `POST` that adds a worklog and a single `DELETE` that
/// removes one by its id, both in `worklogs.rs`. Anything else must change this test
/// deliberately.
#[test]
fn the_crate_writes_worklogs_and_nothing_else() {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    for entry in std::fs::read_dir(src).unwrap() {
        let path = entry.unwrap().path();
        let text = std::fs::read_to_string(&path).unwrap();
        if path.file_name().is_some_and(|name| name == "worklogs.rs") {
            assert_eq!(text.matches(".post_json(").count(), 1);
            assert!(text.contains("\"/rest/api/3/issue/{}/worklog?notifyUsers=false\""));
            assert_eq!(text.matches(".delete(").count(), 1);
            assert!(text.contains(
                "\"/rest/api/3/issue/{issue_key}/worklog/{worklog_id}?notifyUsers=false\""
            ));
        } else {
            for forbidden in [
                "dyn WriteClient",
                "post_json",
                ".delete(",
                "UreqWriteClient",
            ] {
                assert!(!text.contains(forbidden), "{}", path.display());
            }
        }
    }
}
