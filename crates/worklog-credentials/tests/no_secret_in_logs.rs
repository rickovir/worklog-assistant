//! Secrets never reach logs or diagnostic output, with the real Windows Credential Manager.
//!
//! Its own test binary with a single test: tracing caches per-callsite interest, so a
//! test running in parallel without a subscriber could otherwise hide events from this
//! one's subscriber.
#![cfg(windows)]
#![expect(clippy::unwrap_used, reason = "test helpers fail loudly")]

use std::io::Write;
use std::sync::{Arc, Mutex};

use worklog_credentials::{
    CredentialName, CredentialProvider, CredentialSpace, CredentialStore, Secret,
    WindowsCredentialStore,
};

fn secret(text: &str) -> Secret {
    Secret::new(text.to_owned()).unwrap()
}

/// Collects everything the code logs.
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
fn secrets_never_appear_in_logs_or_diagnostics() {
    const TOKEN: &str = "ghp_MustNeverBeLogged_9f8e7d6c";
    let name = CredentialName::new(
        CredentialProvider::GitHub,
        &format!("it-{}-logs", std::process::id()),
    )
    .unwrap();
    let captured = Captured::default();
    let writer = captured.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();

    let mut diagnostics = String::new();
    tracing::subscriber::with_default(subscriber, || {
        let mut store = WindowsCredentialStore::new(CredentialSpace::Development);
        store.put(&name, Some("me"), &secret(TOKEN)).unwrap();
        let read = store.get(&name).unwrap().unwrap();
        diagnostics.push_str(&format!("{read:?} {store:?} {name:?} {name}"));
        // A failing write is logged too.
        let refused = Secret::new(format!("{TOKEN}{}", "x".repeat(2600)));
        diagnostics.push_str(&format!("{refused:?}"));
        store.delete(&name).unwrap();
        let _ = store.get(&name).unwrap();
    });

    let logs = String::from_utf8(captured.0.lock().unwrap().clone()).unwrap();
    assert!(logs.contains(name.as_str()), "logging was captured: {logs}");
    assert!(!logs.contains(TOKEN), "{logs}");
    assert!(!diagnostics.contains(TOKEN), "{diagnostics}");
    assert!(diagnostics.contains("Secret(<redacted>)"));
}
