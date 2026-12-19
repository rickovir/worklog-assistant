//! One fake Claude Code installation per test, around `tests/fake/claude.rs`.
#![allow(dead_code, reason = "each test file uses a part of it")]

use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::json;
use tempfile::TempDir;
use worklog_drafting::{
    Claude, ClaudeError, ClaudeInput, ClaudeModel, ClaudePath, ClaudeRuns, Plan,
};

/// In every input and every answer; must never be in a log, an error or `Debug`.
pub const SEED: &str = "seeded-private-text";

/// Passes the compiled fake to `environment_of_a_draft`.
pub const FAKE_PROGRAM: &str = "WORKLOG_TEST_FAKE_CLAUDE";

pub fn fake_program() -> &'static Path {
    static PROGRAM: OnceLock<PathBuf> = OnceLock::new();
    PROGRAM.get_or_init(|| {
        // Already compiled by the test that started this process.
        if let Some(path) = std::env::var_os(FAKE_PROGRAM) {
            return path.into();
        }
        compiled()
    })
}

/// Compiles the fake once per version of its source. It is built in a folder of its own and
/// then renamed, so two test runs at the same time never see half a program.
fn compiled() -> PathBuf {
    let mut hasher = DefaultHasher::new();
    include_str!("claude.rs").hash(&mut hasher);
    let tmp = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let program = tmp.join(format!("fake-claude-{:016x}.exe", hasher.finish()));
    if program.is_file() {
        return program;
    }
    let build = tempfile::tempdir_in(tmp).unwrap();
    let built = build.path().join("claude.exe");
    let output = Command::new(Path::new(env!("CARGO")).with_file_name("rustc.exe"))
        .args(["--edition", "2024", "-o"])
        .arg(&built)
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake/claude.rs"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    // Fails when another run was faster and its program is in use; that one is the same.
    if let Err(err) = std::fs::rename(&built, &program) {
        assert!(program.is_file(), "{err}");
    }
    program
}

/// One fake installation, signed in with a subscription and answering with a plan.
pub struct Fake {
    root: TempDir,
}

impl Fake {
    pub fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("bin dir")).unwrap();
        let fake = Self { root };
        std::fs::copy(fake_program(), fake.exe()).unwrap();
        fake.set("version.txt", "2.1.351 (Claude Code)\n");
        fake.set(
            "auth.txt",
            json!({
                "loggedIn": true, "authMethod": "claude.ai", "email": "me@example.com",
                "subscriptionType": "pro"
            }),
        );
        fake.answer(json!({ "is_error": false, "structured_output": plan() }));
        fake
    }

    pub fn exe(&self) -> PathBuf {
        self.root.path().join("bin dir").join("claude.exe")
    }

    pub fn file(&self, name: &str) -> PathBuf {
        self.exe().with_file_name(name)
    }

    pub fn set(&self, name: &str, text: impl ToString) {
        std::fs::write(self.file(name), text.to_string()).unwrap();
    }

    pub fn answer(&self, answer: serde_json::Value) {
        self.set("draft.txt", answer);
    }

    pub fn recorded(&self, name: &str) -> String {
        std::fs::read_to_string(self.file(name)).unwrap()
    }

    pub fn work_dir(&self) -> PathBuf {
        self.root.path().join("work")
    }

    pub fn locate(&self) -> Result<Claude, ClaudeError> {
        let path = ClaudePath::parse(self.exe().to_str().unwrap()).unwrap();
        Claude::locate(Some(&path), &self.work_dir())
    }

    pub fn draft(&self) -> Result<Plan, ClaudeError> {
        ClaudeRuns::default().draft(&self.locate().unwrap(), &input(), &ClaudeModel::default())
    }

    /// Whether the program the fake started is still writing.
    pub fn child_is_alive(&self) -> bool {
        let size = || std::fs::metadata(self.file("beat")).map_or(0, |m| m.len());
        let before = size();
        assert!(before > 0, "the fake never started its child");
        thread::sleep(Duration::from_millis(300));
        size() > before
    }

    pub fn wait_for_child(&self) {
        let started = Instant::now();
        while std::fs::metadata(self.file("beat")).map_or(0, |m| m.len()) == 0 {
            assert!(started.elapsed() < Duration::from_secs(20), "no child");
            thread::sleep(Duration::from_millis(10));
        }
    }
}

pub fn plan() -> serde_json::Value {
    json!({
        "lines": [{
            "entryIds": [18], "ticketKey": "DEMO-12", "comment": SEED,
            "confidence": "high", "reason": SEED
        }],
        "unmatched": [{ "entryId": 24, "reason": SEED }]
    })
}

pub fn input() -> ClaudeInput {
    ClaudeInput {
        json: format!(r#"{{"entries":[{{"id":18,"note":"{SEED} é"}}],"tickets":[]}}"#),
        entry_count: 2,
        ticket_count: 1,
        development_count: 0,
    }
}
