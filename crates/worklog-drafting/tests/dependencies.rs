//! The code that talks to Claude cannot reach the Jira token (proposal §9, §10):
//! `cargo tree -p worklog-drafting -e normal`.
//!
//! `worklog-credentials` is reached only through `worklog-exporter` → `worklog-storage`,
//! which stores the *names* of credentials; it is never a direct dependency and this crate
//! never calls it. Neither the Jira connector nor the HTTP client is linked at all.

use std::process::Command;

fn tree(extra: &[&str]) -> Vec<String> {
    let output = Command::new(env!("CARGO"))
        .args([
            "tree",
            "-p",
            "worklog-drafting",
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
fn neither_jira_nor_a_network_client_is_linked() {
    let all = tree(&[]);
    assert!(all.iter().any(|c| c == "worklog-exporter"), "{all:?}");
    for forbidden in [
        "worklog-jira",
        "worklog-http",
        "worklog-github",
        "worklog-gitlab",
        "worklog-git",
        "worklog-tracker",
        "worklog-windows-monitor",
        "ureq",
        "reqwest",
        "hyper",
    ] {
        assert!(!all.iter().any(|c| c == forbidden), "{forbidden} is linked");
    }
    assert!(!all.iter().any(|c| c.starts_with("tauri")), "{all:?}");
}

#[test]
fn direct_dependencies_hold_no_credentials_or_storage() {
    let mut direct: Vec<String> = tree(&["--depth", "1"])
        .into_iter()
        .filter(|c| c != "worklog-drafting")
        .collect();
    direct.sort();
    assert_eq!(
        direct,
        [
            "chrono",
            "serde",
            "serde_json",
            "thiserror",
            "tracing",
            "windows-sys",
            "worklog-exporter"
        ]
    );
}

#[test]
fn the_sources_never_name_credentials_or_storage_and_only_the_runner_does_io() {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    for file in std::fs::read_dir(src).expect("src exists") {
        let path = file.expect("readable").path();
        let text = std::fs::read_to_string(&path).expect("readable");
        let mut forbidden = vec!["worklog_credentials", "worklog_storage"];
        // Only the Claude runner starts a program, and everything else is pure.
        if !["claude.rs", "process.rs"]
            .iter()
            .any(|name| path.ends_with(name))
        {
            forbidden.extend(["std::process", "std::fs", "std::env", "std::thread"]);
        }
        for forbidden in forbidden {
            assert!(
                !text.contains(forbidden),
                "{forbidden} in {}",
                path.display()
            );
        }
    }
}
