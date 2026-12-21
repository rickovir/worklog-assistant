//! The server links nothing that tracks, monitors, talks to a network or a provider
//! (proposal §3, §9): `cargo tree -p worklog-mcp -e normal`.
//!
//! `worklog-credentials` is reached only through `worklog-storage`, which stores the
//! *names* of credentials for its connections table; it is never a direct dependency
//! and this crate never calls it.

use std::process::Command;

fn tree(extra: &[&str]) -> Vec<String> {
    let output = Command::new(env!("CARGO"))
        .args([
            "tree",
            "-p",
            "worklog-mcp",
            "-e",
            "normal",
            "--prefix",
            "none",
            "--offline",
        ])
        .args(extra)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .expect("cargo tree runs");
    assert!(
        output.status.success(),
        "cargo tree failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| line.split_whitespace().next().map(str::to_owned))
        .collect()
}

#[test]
fn nothing_that_tracks_monitors_or_connects_is_linked() {
    let all = tree(&[]);
    assert!(all.iter().any(|c| c == "worklog-storage"), "{all:?}");
    for forbidden in [
        "tauri",
        "worklog-tracker",
        "worklog-windows-monitor",
        "worklog-http",
        "worklog-git",
        "worklog-github",
        "worklog-gitlab",
        "worklog-jira",
        "worklog-drafting",
        // An HTTP client or server, or a TLS stack: `rmcp` has all of them behind features
        // that must stay off.
        "reqwest",
        "ureq",
        "hyper",
        "http",
        "tower-service",
        "rustls",
        "native-tls",
        // `rmcp`'s client side, which could start other programs.
        "process-wrap",
    ] {
        assert!(!all.iter().any(|c| c == forbidden), "{forbidden} is linked");
    }
    assert!(!all.iter().any(|c| c.starts_with("tauri")), "{all:?}");
}

#[test]
fn direct_dependencies_are_the_ones_the_proposal_names() {
    let direct: Vec<String> = tree(&["--depth", "1"])
        .into_iter()
        .filter(|c| c != "worklog-mcp")
        .collect();
    let allowed = [
        "chrono",
        // Names the OS time zone, as in the desktop export.
        "iana-time-zone",
        "rmcp",
        "schemars",
        "serde",
        "serde_json",
        "thiserror",
        "tokio",
        "tracing",
        "tracing-subscriber",
        "worklog-core",
        "worklog-exporter",
        "worklog-storage",
    ];
    for name in &direct {
        assert!(
            allowed.contains(&name.as_str()),
            "unexpected direct dependency {name}"
        );
    }
    assert!(!direct.iter().any(|c| c == "worklog-credentials"));
}
