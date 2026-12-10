//! What never reaches the database file or the logs: the token, anyone's email, other
//! people's text, code from suggestions, system-note text, and bodies while body storage
//! is off.
//!
//! Its own test binary with a single test: tracing caches per-callsite interest, so a
//! test running in parallel without a subscriber could otherwise hide events from this
//! one's subscriber.
#![expect(clippy::unwrap_used, reason = "tests fail loudly")]

mod common;

use std::io::Write;
use std::sync::{Arc, Mutex};

use common::*;
use serde_json::json;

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

fn contains(haystack: &[u8], needle: &str) -> bool {
    haystack
        .windows(needle.len())
        .any(|w| w.eq_ignore_ascii_case(needle.as_bytes()))
}

#[test]
fn tokens_emails_code_and_other_peoples_text_never_reach_disk_or_logs() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("worklog.db");
    let captured = Captured::default();
    let writer = captured.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();

    tracing::subscriber::with_default(subscriber, || {
        let mut world = World::on_disk(&db);
        let g = &world.gitlab;
        g.on(
            &mrs_path(),
            ok(json!([
                mr(1001, 1, ME, &hours_ago(1), &[COLLEAGUE]),
                mr(1002, 2, COLLEAGUE, &hours_ago(2), &[ME])
            ])),
        );
        quiet_mr(g, 1);
        quiet_mr(g, 2);
        g.set(
            &mr_path(1, "commits"),
            ok(json!([{ "id": "cccccccccccccccccccccccccccccccccccccccc",
                        "author_email": COLLEAGUE_EMAIL, "committer_email": COLLEAGUE_EMAIL,
                        "message": "SECRET_COMMIT_MESSAGE" }])),
        );
        let mut suggestion = note(
            3002,
            COLLEAGUE,
            "their words\n```suggestion:-0+0\nSECRET_SOURCE_LINE\n```",
            &hours_ago(2),
        );
        suggestion["suggestions"] = json!([{ "id": 1, "from_content": "SECRET_SOURCE_LINE",
                                             "to_content": "SECRET_SOURCE_LINE" }]);
        g.set(
            &mr_path(2, "discussions"),
            ok(json!([
                thread(
                    "d",
                    vec![
                        note(3001, ME, "my private remark", &hours_ago(2)),
                        suggestion
                    ]
                ),
                single(
                    "s",
                    system(3003, ME, "approved this merge request", &hours_ago(2))
                ),
            ])),
        );
        g.set(
            &mr_path(2, "approvals"),
            ok(approved_by(&[(ME, Some(&hours_ago(2)))])),
        );
        let report = world.sync();
        assert_eq!(
            report.status,
            worklog_evidence::SyncRunStatus::Ok,
            "{report:?}"
        );
        // Two merge requests, my comment and my approval (without bodies).
        assert_eq!(world.evidence().len(), 4);
        drop(world);
    });

    let mut bytes = Vec::new();
    for entry in std::fs::read_dir(dir.path()).unwrap() {
        bytes.extend(std::fs::read(entry.unwrap().path()).unwrap());
    }
    let logs = captured.0.lock().unwrap().clone();
    assert!(!logs.is_empty(), "the sync logs something");
    for forbidden in [
        TOKEN,
        COLLEAGUE_EMAIL,
        "me@corp.example",
        "SECRET_SOURCE_LINE",
        "SECRET_COMMIT_MESSAGE",
        "their words",
        "my private remark",
        "approved this merge request",
        "Description written by the author.",
        "Full Name",
        "avatar",
    ] {
        assert!(
            !contains(&bytes, forbidden),
            "database files contain {forbidden:?}"
        );
        assert!(!contains(&logs, forbidden), "logs contain {forbidden:?}");
    }
}
