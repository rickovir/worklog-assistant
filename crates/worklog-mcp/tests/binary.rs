//! The built `worklog-mcp` program, started as a client starts it (proposal §9): with
//! `--db <temporary file>`, spoken to over its stdin and stdout.
//!
//! Every start gets an `APPDATA` of its own, so not even a mistake here can reach the live
//! database.
#![expect(clippy::unwrap_used, reason = "tests")]

mod common;
mod rpc;

use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, ExitStatus, Output, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tempfile::TempDir;

use common::{NOTE_SENTINELS, TITLE_SENTINELS, assert_never_leaks, contains_any, seeded_db};
use rpc::{
    PROTOCOL, SCHEMA_FILE, SCHEMA_URI, TOOLS, call, draft_worklogs, initialize, initialized,
    invalid_params, prompt_text, request, structured, tool_error,
};

const PATIENCE: Duration = Duration::from_secs(30);

fn program(appdata: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_worklog-mcp"));
    command
        .env("APPDATA", appdata)
        // The most talkative setting there is; the program must not follow it.
        .env("RUST_LOG", "trace")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

/// Runs to the end with stdin closed at once.
fn run(args: &[&str]) -> Output {
    let appdata = tempfile::tempdir().unwrap();
    program(appdata.path())
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

struct Server {
    child: Child,
    stdin: Option<ChildStdin>,
    /// Every line of stdout as it arrives; closed at its end.
    stdout: Receiver<String>,
    stderr: Option<JoinHandle<String>>,
    next_id: i64,
    _appdata: TempDir,
}

impl Server {
    fn start(db: &Path, flags: &[&str]) -> Self {
        let appdata = tempfile::tempdir().unwrap();
        let mut child = program(appdata.path())
            .args([OsStr::new("--db"), db.as_os_str()])
            .args(flags)
            .spawn()
            .unwrap();
        let (lines, stdout) = channel();
        let out = BufReader::new(child.stdout.take().unwrap());
        std::thread::spawn(move || {
            for line in out.lines() {
                if lines.send(line.unwrap()).is_err() {
                    break;
                }
            }
        });
        let mut err = child.stderr.take().unwrap();
        let stderr = std::thread::spawn(move || {
            let mut text = String::new();
            err.read_to_string(&mut text).unwrap();
            text
        });
        Self {
            stdin: child.stdin.take(),
            child,
            stdout,
            stderr: Some(stderr),
            next_id: 0,
            _appdata: appdata,
        }
    }

    /// Starts and completes the handshake.
    fn ready(db: &Path, flags: &[&str]) -> Self {
        let mut server = Self::start(db, flags);
        let response = server.request("initialize", &initialize(PROTOCOL));
        assert_eq!(response["result"]["serverInfo"]["name"], "worklog-mcp");
        server.send(&initialized());
        server
    }

    fn send(&mut self, message: &Value) {
        let stdin = self.stdin.as_mut().unwrap();
        writeln!(stdin, "{message}").unwrap();
        stdin.flush().unwrap();
    }

    fn request(&mut self, method: &str, params: &Value) -> Value {
        self.next_id += 1;
        let id = self.next_id;
        self.send(&request(id, method, params));
        let line = self.stdout.recv_timeout(PATIENCE).expect("an answer");
        let response: Value = serde_json::from_str(&line).expect("only protocol messages");
        assert_eq!(response["jsonrpc"], "2.0");
        assert_eq!(response["id"], id, "{response}");
        response
    }

    fn call(&mut self, tool: &str, arguments: &Value) -> Value {
        self.request("tools/call", &call(tool, arguments))
    }

    /// Closes stdin and waits for the program to end. Returns its status, what was still on
    /// stdout, and stderr.
    fn close(mut self) -> (ExitStatus, Vec<String>, String) {
        drop(self.stdin.take());
        let deadline = Instant::now() + PATIENCE;
        let status = loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                break status;
            }
            assert!(
                Instant::now() < deadline,
                "still running after stdin closed"
            );
            std::thread::sleep(Duration::from_millis(5));
        };
        let rest = self.stdout.iter().collect();
        let stderr = self.stderr.take().unwrap().join().unwrap();
        (status, rest, stderr)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        // Only after a failed assertion: `close` has waited for the end already.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn it_serves_over_stdio_until_stdin_closes_and_logs_no_data() {
    let db = seeded_db();
    let mut server = Server::ready(&db.path, &["--include-development-activity"]);
    let list = server.request("tools/list", &json!({}));
    let tools = list["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), TOOLS.len());
    let range = json!({ "startDate": "2026-12-06", "endDate": "2026-12-11" });
    let entries = structured(&server.call("get_entries", &range));
    assert_eq!(entries["exportSchemaVersion"], "1.2");
    assert!(contains_any(&entries.to_string(), NOTE_SENTINELS));
    structured(&server.call(
        "get_day",
        &json!({ "date": "2026-12-07", "detail": "timeline" }),
    ));
    invalid_params(&server.call("get_day", &json!({ "date": "SENTINEL-ARGUMENT" })));

    let (status, rest, stderr) = server.close();
    assert!(status.success(), "{status}: {stderr}");
    assert_eq!(rest, Vec::<String>::new());
    // The log has the calls, and nothing of what was asked or answered.
    assert!(stderr.contains("get_entries"), "{stderr}");
    assert!(stderr.contains("elapsed_ms"), "{stderr}");
    assert!(stderr.contains("invalid_params"), "{stderr}");
    assert!(stderr.contains("stopped"), "{stderr}");
    assert_never_leaks(&stderr);
    for secret in [
        "SENTINEL",
        "Code.exe",
        "Worklog\"",
        "PROJ-881",
        "2026-12-07",
        "worklog.db",
        "test-client",
    ] {
        assert!(!stderr.contains(secret), "{secret} logged: {stderr}");
    }
}

#[test]
fn it_serves_the_prompt_and_the_schema_without_a_database_and_logs_no_arguments() {
    let dir = tempfile::tempdir().unwrap();
    let mut server = Server::ready(&dir.path().join("worklog.db"), &[]);
    let prompts = server.request("prompts/list", &json!({}));
    assert_eq!(prompts["result"]["prompts"][0]["name"], "draft_worklogs");
    let range = json!({ "startDate": "2026-12-07", "endDate": "2026-12-11" });
    let text = prompt_text(&server.request("prompts/get", &draft_worklogs(&range)));
    assert!(text.contains("2026-12-07 to 2026-12-11"), "{text}");
    let bad = json!({ "startDate": "SENTINEL-ARGUMENT", "endDate": "2026-12-11" });
    invalid_params(&server.request("prompts/get", &draft_worklogs(&bad)));

    let resources = server.request("resources/list", &json!({}));
    assert_eq!(resources["result"]["resources"][0]["uri"], SCHEMA_URI);
    let read = server.request("resources/read", &json!({ "uri": SCHEMA_URI }));
    assert_eq!(
        read["result"]["contents"][0]["text"],
        std::fs::read_to_string(SCHEMA_FILE).unwrap()
    );
    let unknown = server.request(
        "resources/read",
        &json!({ "uri": "worklog://SENTINEL-URI" }),
    );
    assert_eq!(unknown["error"]["code"], -32002, "{unknown}");

    let (status, rest, stderr) = server.close();
    assert!(status.success(), "{status}: {stderr}");
    assert_eq!(rest, Vec::<String>::new());
    for logged in [
        "draft_worklogs",
        "invalid_params",
        "activity-export-v1",
        "resource_not_found",
    ] {
        assert!(stderr.contains(logged), "{logged} not logged: {stderr}");
    }
    for secret in ["SENTINEL", "2026-12-07", "2026-12-11", "worklog.db"] {
        assert!(!stderr.contains(secret), "{secret} logged: {stderr}");
    }
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn the_flags_reach_the_server() {
    let db = seeded_db();
    let mut server = Server::ready(&db.path, &["--exclude-window-titles", "--exclude-notes"]);
    let status = structured(&server.call("get_status", &json!({})));
    assert_eq!(
        status["exposure"],
        json!({ "windowTitles": "excluded", "notes": false, "developmentActivity": false })
    );
    let mut text = String::new();
    for date in ["2026-12-06", "2026-12-07", "2026-12-08"] {
        for detail in ["summary", "timeline"] {
            let day = server.call("get_day", &json!({ "date": date, "detail": detail }));
            text.push_str(&structured(&day).to_string());
        }
    }
    assert!(text.contains("Code.exe"));
    assert!(!contains_any(&text, TITLE_SENTINELS));
    assert!(!contains_any(&text, NOTE_SENTINELS));
    assert!(server.close().0.success());
}

#[test]
fn it_starts_without_a_database_and_creates_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("worklog.db");
    let mut server = Server::ready(&path, &[]);
    let status = structured(&server.call("get_status", &json!({})));
    assert_eq!(status["database"]["state"], "missing");
    let text = tool_error(&server.call("get_day", &json!({ "date": "2026-12-07" })));
    assert!(
        text.contains("No Worklog Assistant database found"),
        "{text}"
    );
    let (status, _, stderr) = server.close();
    assert!(status.success());
    assert!(stderr.contains("database_missing"), "{stderr}");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn stdin_closed_before_the_handshake_is_a_normal_end() {
    let dir = tempfile::tempdir().unwrap();
    let server = Server::start(&dir.path().join("worklog.db"), &[]);
    let (status, stdout, stderr) = server.close();
    assert!(status.success(), "{stderr}");
    assert_eq!(stdout, Vec::<String>::new());
}

/// Both programs are installed together, so they carry one version (ADR-0024). Tauri takes the
/// app's from its Cargo package, unless `tauri.conf.json` sets another one.
#[test]
fn the_version_is_the_one_of_the_app() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let config =
        std::fs::read_to_string(root.join("apps/desktop/src-tauri/tauri.conf.json")).unwrap();
    let config: Value = serde_json::from_str(&config).unwrap();
    assert_eq!(config.get("version"), None);

    let metadata = Command::new(env!("CARGO"))
        .args([
            "metadata",
            "--no-deps",
            "--offline",
            "--format-version",
            "1",
        ])
        .current_dir(&root)
        .output()
        .unwrap();
    assert!(metadata.status.success());
    let metadata: Value = serde_json::from_slice(&metadata.stdout).unwrap();
    let app = metadata["packages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|package| package["name"] == "worklog-desktop")
        .unwrap();

    let printed = String::from_utf8(run(&["--version"]).stdout).unwrap();
    assert_eq!(
        printed.trim_end().strip_prefix("worklog-mcp "),
        app["version"].as_str()
    );
}

#[test]
fn version_is_printed_and_a_bad_command_line_is_refused_on_stderr() {
    let version = run(&["--version"]);
    assert!(version.status.success());
    assert_eq!(
        String::from_utf8(version.stdout).unwrap().trim_end(),
        format!("worklog-mcp {}", worklog_mcp::SERVER_VERSION)
    );

    let bad = run(&["--include-window-titles"]);
    assert_eq!(bad.status.code(), Some(2));
    assert!(bad.stdout.is_empty());
    let stderr = String::from_utf8(bad.stderr).unwrap();
    assert!(stderr.contains("unknown argument"), "{stderr}");
}
