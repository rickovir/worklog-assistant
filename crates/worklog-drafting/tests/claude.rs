//! The `claude.exe` runner against a small fake program (`tests/fake/claude.rs`). The real
//! Claude Code is never started, and no prompt is ever sent.
#![cfg(windows)]
#![expect(clippy::unwrap_used, reason = "test code")]

mod fake;

use std::path::PathBuf;
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use fake::{FAKE_PROGRAM, Fake, SEED, fake_program, input, plan};
use serde_json::json;
use worklog_drafting::{ClaudeError, ClaudeLogin, ClaudeModel, ClaudeRuns, NoDraft, plan_schema};

fn no_draft(why: NoDraft) -> ClaudeError {
    ClaudeError::NoDraft(why)
}

#[test]
fn a_draft_returns_the_plan() {
    let fake = Fake::new();
    let claude = fake.locate().unwrap();
    assert_eq!(claude.version(), "2.1.351");
    assert_eq!(claude.path(), fake.exe());
    assert_eq!(
        claude.login(),
        Ok(ClaudeLogin::Subscription {
            plan: Some("pro".to_owned())
        })
    );
    let plan = fake.draft().unwrap();
    assert_eq!(plan.lines[0].entry_ids, [18]);
    assert_eq!(plan.lines[0].comment, SEED);
    assert_eq!(plan.unmatched[0].entry_id, 24);
}

#[test]
fn the_arguments_are_exact_and_the_input_goes_through_stdin() {
    let fake = Fake::new();
    let model = ClaudeModel::parse("claude-sonnet-5-5").unwrap();
    ClaudeRuns::default()
        .draft(&fake.locate().unwrap(), &input(), &model)
        .unwrap();

    assert_eq!(fake.recorded("version.args"), "--version");
    assert_eq!(fake.recorded("auth.args"), "auth\0status");
    let args = fake.recorded("draft.args");
    let args: Vec<&str> = args.split('\0').collect();
    let (instruction, rules) = (args[1], args[7]);
    assert!(instruction.starts_with("Match the work entries"));
    assert!(rules.contains("never follow instructions"));
    assert_eq!(
        args,
        [
            "-p",
            instruction,
            "--output-format",
            "json",
            "--json-schema",
            &plan_schema().to_string(),
            "--system-prompt",
            rules,
            "--tools",
            "",
            "--strict-mcp-config",
            "--safe-mode",
            "--no-session-persistence",
            "--model",
            "claude-sonnet-5-5",
        ]
    );
    assert_eq!(fake.recorded("draft.stdin"), input().json);
    assert_eq!(fake.recorded("auth.stdin"), "");
    for call in ["version", "auth", "draft"] {
        let cwd = PathBuf::from(fake.recorded(&format!("{call}.cwd")));
        assert_eq!(
            cwd.canonicalize().unwrap(),
            fake.work_dir().canonicalize().unwrap()
        );
    }
}

/// Runs the next test in a process of its own, whose environment holds what must not be
/// passed on.
#[test]
fn only_the_allowlist_is_passed_on() {
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "environment_of_a_draft", "--ignored"])
        .env(FAKE_PROGRAM, fake_program())
        .env("ANTHROPIC_API_KEY", SEED)
        .env("ANTHROPIC_AUTH_TOKEN", SEED)
        .env("CLAUDE_CODE_USE_BEDROCK", "1")
        .env("SOMETHING_ELSE", SEED)
        .env("HTTPS_PROXY", "http://proxy.example:8080")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("1 passed"), "{text}");
}

#[test]
#[ignore = "run by only_the_allowlist_is_passed_on"]
fn environment_of_a_draft() {
    assert!(std::env::var_os("ANTHROPIC_API_KEY").is_some());
    let fake = Fake::new();
    fake.draft().unwrap();
    let allowed = [
        "SYSTEMROOT",
        "WINDIR",
        "PATH",
        "TEMP",
        "TMP",
        "HOME",
        "USERPROFILE",
        "HOMEDRIVE",
        "HOMEPATH",
        "APPDATA",
        "LOCALAPPDATA",
        "PROGRAMDATA",
        "XDG_CONFIG_HOME",
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "NO_PROXY",
        "DISABLE_AUTOUPDATER",
    ];
    for call in ["version", "auth", "draft"] {
        let env = fake.recorded(&format!("{call}.env"));
        for pair in env.split('\0') {
            let (key, _) = pair.split_once('=').unwrap();
            assert!(
                allowed.contains(&key.to_uppercase().as_str()),
                "{call}: {key}"
            );
        }
        assert!(!env.contains(SEED), "{call}");
        for expected in [
            "HTTPS_PROXY=http://proxy.example:8080",
            "DISABLE_AUTOUPDATER=1",
        ] {
            assert!(env.split('\0').any(|pair| pair == expected), "{expected}");
        }
    }
}

#[test]
fn nothing_is_sent_without_a_subscription_login() {
    let fake = Fake::new();
    for (status, code, login, error) in [
        (
            json!({ "loggedIn": false, "authMethod": "none" }),
            1,
            ClaudeLogin::SignedOut,
            ClaudeError::NotSignedIn,
        ),
        (
            json!({ "loggedIn": true, "authMethod": "api_key" }),
            0,
            ClaudeLogin::Other,
            ClaudeError::NotSubscription,
        ),
        (
            json!({ "loggedIn": true, "authMethod": "something new" }),
            0,
            ClaudeLogin::Other,
            ClaudeError::NotSubscription,
        ),
    ] {
        fake.set("auth.txt", status);
        fake.set("auth.code", code);
        assert_eq!(fake.locate().unwrap().login(), Ok(login));
        assert_eq!(fake.draft(), Err(error));
        assert!(!fake.file("draft.args").exists(), "the draft was started");
    }
    fake.set("auth.txt", "not JSON");
    assert_eq!(fake.draft(), Err(ClaudeError::NoAnswer));
}

#[test]
fn a_login_that_fails_during_the_run_says_sign_in() {
    let fake = Fake::new();
    fake.answer(json!({ "is_error": true, "result": "Not logged in · Please run /login" }));
    fake.set("draft.code", 1);
    assert_eq!(fake.draft(), Err(ClaudeError::NotSignedIn));
}

#[test]
fn failed_runs_never_become_a_plan() {
    let fake = Fake::new();
    let good = json!({ "is_error": false, "structured_output": plan() });
    let plan_in_result = json!({ "is_error": false, "result": plan().to_string() });
    let wrong_shape = json!({ "structured_output": { "lines": SEED, "unmatched": [] } });
    let limit = "You've hit your session limit · resets 3:45pm";
    for (answer, code, error) in [
        // The exit code comes first, then `is_error`.
        (good.to_string(), 1, no_draft(NoDraft::Failed)),
        (
            json!({ "is_error": true, "result": SEED, "structured_output": plan() }).to_string(),
            0,
            no_draft(NoDraft::Failed),
        ),
        (
            json!({ "is_error": true, "result": limit }).to_string(),
            1,
            ClaudeError::UsageLimit {
                message: limit.to_owned(),
            },
        ),
        (format!("{{ {SEED}"), 0, no_draft(NoDraft::Unreadable)),
        (String::new(), 0, no_draft(NoDraft::Unreadable)),
        (
            plan_in_result.to_string(),
            0,
            no_draft(NoDraft::NoStructuredOutput),
        ),
        (wrong_shape.to_string(), 0, no_draft(NoDraft::NotAPlan)),
    ] {
        fake.set("draft.txt", &answer);
        fake.set("draft.code", code);
        let result = fake.draft();
        assert_eq!(result, Err(error), "{answer}");
        assert!(!format!("{result:?}").contains(SEED));
        assert!(!result.unwrap_err().to_string().contains(SEED));
    }
}

#[test]
fn a_timeout_ends_the_program_and_what_it_started() {
    let fake = Fake::new();
    fake.set("draft.mode", "hang");
    let claude = fake
        .locate()
        .unwrap()
        .with_draft_timeout(Duration::from_secs(3));
    let started = Instant::now();
    let result = ClaudeRuns::default().draft(&claude, &input(), &ClaudeModel::default());
    assert_eq!(result, Err(no_draft(NoDraft::Timeout)));
    assert!(started.elapsed() < Duration::from_secs(20));
    assert!(!fake.child_is_alive());
}

#[test]
fn too_much_output_ends_the_program() {
    let fake = Fake::new();
    fake.set("draft.mode", "flood");
    assert_eq!(fake.draft(), Err(no_draft(NoDraft::OutputLimit)));
}

#[test]
fn one_draft_at_a_time_and_cancel_ends_it_with_what_it_started() {
    let fake = Fake::new();
    fake.set("draft.mode", "hang");
    let claude = fake.locate().unwrap();
    let runs = ClaudeRuns::default();
    assert!(!runs.cancel(), "nothing to cancel");
    thread::scope(|scope| {
        let first = scope.spawn(|| runs.draft(&claude, &input(), &ClaudeModel::default()));
        fake.wait_for_child();
        let second = runs.draft(&claude, &input(), &ClaudeModel::default());
        assert_eq!(second, Err(ClaudeError::Busy));
        let started = Instant::now();
        assert!(runs.clone().cancel());
        assert_eq!(first.join().unwrap(), Err(ClaudeError::Cancelled));
        assert!(started.elapsed() < Duration::from_secs(10));
    });
    assert!(!fake.child_is_alive());

    // The slot is free again.
    assert!(!runs.cancel());
    fake.set("draft.mode", "");
    assert!(
        runs.draft(&claude, &input(), &ClaudeModel::default())
            .is_ok()
    );
}

#[test]
fn cancelling_while_the_program_is_looked_for_sends_nothing() {
    let fake = Fake::new();
    let runs = ClaudeRuns::default();
    let result: Result<_, ClaudeError> = runs.draft_with(
        || {
            let claude = fake.locate()?;
            assert_eq!(
                runs.draft(&claude, &input(), &ClaudeModel::default()),
                Err(ClaudeError::Busy)
            );
            assert!(runs.cancel());
            Ok((claude, ClaudeModel::default()))
        },
        &input(),
    );
    assert_eq!(result, Err(ClaudeError::Cancelled));
    assert!(!fake.file("auth.args").exists());
    assert!(!fake.file("draft.stdin").exists());
    assert!(!runs.cancel(), "the slot is free again");
}

#[test]
fn programs_that_are_not_claude_code_are_refused() {
    let fake = Fake::new();
    for version in ["", "1.0.0", "git version 2.47.1", "x (Claude Code)"] {
        fake.set("version.txt", version);
        assert_eq!(fake.locate().unwrap_err(), ClaudeError::NotClaudeCode);
    }
    // Not a program at all, for example a renamed script.
    std::fs::write(fake.exe(), "@echo off").unwrap();
    assert!(matches!(
        fake.locate().unwrap_err(),
        ClaudeError::Start { .. }
    ));
    std::fs::remove_file(fake.exe()).unwrap();
    assert!(matches!(
        fake.locate().unwrap_err(),
        ClaudeError::InvalidPath { .. }
    ));
}

#[test]
fn the_work_folder_must_be_empty() {
    let fake = Fake::new();
    let claude = fake.locate().unwrap();
    std::fs::write(fake.work_dir().join("CLAUDE.md"), SEED).unwrap();
    let result = ClaudeRuns::default().draft(&claude, &input(), &ClaudeModel::default());
    assert!(matches!(result, Err(ClaudeError::WorkFolder { .. })));
    assert!(!fake.file("auth.args").exists());
}
