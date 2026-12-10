//! What never reaches the database file or the logs: the token, other people's emails,
//! other people's text, source code from diff hunks, and bodies while body storage is off.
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
        .any(|w| w == needle.as_bytes())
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
        world.github.on(
            &pulls_path(),
            ok(json!([
                pr(1001, 1, ME, &hours_ago(1)),
                pr(1002, 2, COLLEAGUE, &hours_ago(2))
            ])),
        );
        quiet_pr(&world.github, 1);
        quiet_pr(&world.github, 2);
        world.github.set(
            &pr_path(1, "commits"),
            ok(json!([{ "sha": "cccccccccccccccccccccccccccccccccccccccc",
                        "commit": { "author": { "email": COLLEAGUE_EMAIL } } }])),
        );
        world.github.set(
            &pr_path(1, "reviews"),
            ok(
                json!([{ "id": 1, "user": user(COLLEAGUE), "state": "APPROVED",
                        "submitted_at": hours_ago(1), "body": "LGTM from colleague" }]),
            ),
        );
        world.github.set(
            &pr_path(2, "comments_diff"),
            ok(json!([
                { "id": 2, "user": user(ME), "path": "src/lib.rs", "line": 1,
                  "created_at": hours_ago(1), "updated_at": hours_ago(1),
                  "body": "my private remark", "diff_hunk": "@@ SECRET_SOURCE_LINE" },
                { "id": 3, "user": user(COLLEAGUE), "path": "src/lib.rs", "line": 2,
                  "created_at": hours_ago(1), "updated_at": hours_ago(1),
                  "body": "their words", "diff_hunk": "@@ SECRET_SOURCE_LINE" },
            ])),
        );
        let report = world.sync();
        assert_eq!(
            report.status,
            worklog_evidence::SyncRunStatus::Ok,
            "{report:?}"
        );
        // The pull requests and my diff comment are stored (without bodies).
        assert_eq!(world.evidence().len(), 3);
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
        "7+me@users.noreply.github.com",
        "SECRET_SOURCE_LINE",
        "their words",
        "LGTM from colleague",
        "my private remark",
        "Description written by the author.",
    ] {
        assert!(
            !contains(&bytes, forbidden),
            "database files contain {forbidden:?}"
        );
        assert!(!contains(&logs, forbidden), "logs contain {forbidden:?}");
    }
}
