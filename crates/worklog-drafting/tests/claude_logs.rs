//! What a draft logs. In a file of its own, because `tracing` decides once per process
//! whether a message is wanted.
#![cfg(windows)]
#![expect(clippy::unwrap_used, reason = "test code")]

mod fake;

use std::io::Write;
use std::sync::{Arc, Mutex};

use fake::{Fake, SEED, input};
use serde_json::json;

#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl Write for Log {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn logs_and_debug_hold_counts_only() {
    let log = Log::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    let fake = Fake::new();
    let plan = tracing::subscriber::with_default(subscriber, || {
        let plan = fake.draft().unwrap();
        fake.answer(json!({ "is_error": true, "result": SEED }));
        fake.draft().unwrap_err();
        plan
    });
    let log = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
    for expected in [
        "claude returned a draft",
        "claude returned no draft",
        "duration_ms=",
        "exit_code=0",
        "entries=2",
        "lines=1",
        "unmatched=1",
    ] {
        assert!(log.contains(expected), "{expected} in {log}");
    }
    for text in [
        log,
        format!("{:?}", input()),
        format!("{plan:?} {:?} {:?}", plan.lines, plan.unmatched),
    ] {
        for private in [SEED, "DEMO-12", "me@example.com"] {
            assert!(!text.contains(private), "{private} in {text}");
        }
    }
}
