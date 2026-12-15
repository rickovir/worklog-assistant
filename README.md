# Worklog Assistant

Local-first Windows desktop app that records foreground application activity during
explicitly started tracking sessions. Later phases expose the data to Claude Desktop and
Claude Code through MCP to draft Jira worklogs.

Status: Phase 1 (tracking engine, storage, Windows monitoring), Phase 2 (daily
dashboard) and Phase 3 (JSON export) are implemented.

The dashboard shows one local calendar day at a time: tracked, active and idle time, the
number of sessions (interrupted ones flagged), time per application, the active/idle
split, and a timeline per session with sleep gaps. Navigate with previous/next, Today,
or the date picker. Day boundaries and all totals are computed in Rust (ADR-0006).

**Export JSON…** writes one day or an inclusive range of up to 31 days to a file chosen in
the native Save dialog. The file follows the versioned contract in
`docs/schema/activity-export-v1.md` (ADR-0007): integer millisecond durations, UTC
timestamps, privacy rules applied, no process IDs or executable paths, and excluded
applications without their names. The database is only read, in one snapshot.

## Layout

```
crates/worklog-core             domain models, config, privacy policy, ports, daily reporting
crates/worklog-correlation      time correlation: ledger, categories, suggestions (ADR-0018), no I/O
crates/worklog-credentials      connection tokens in Windows Credential Manager (ADR-0012)
crates/worklog-evidence         development evidence domain model (ADR-0008), no I/O
crates/worklog-git              local Git collector: discovery, safe git.exe runner (ADR-0013)
crates/worklog-github           GitHub REST connector: pull requests, reviews, comments (ADR-0015)
crates/worklog-gitlab           GitLab Self-Managed REST connector: merge requests, notes, approvals (ADR-0016)
crates/worklog-http             pinned HTTPS client (ureq, Windows certificate store) (ADR-0009)
crates/worklog-storage          SQLite (rusqlite): migrations, repositories, concurrency
crates/worklog-exporter         versioned JSON export contract (v1), atomic file write
crates/worklog-tracker          session lifecycle, aggregation, recovery (no Tauri/Win32)
crates/worklog-windows-monitor  Win32 foreground window, process, idle, lock
apps/desktop                    Tauri 2 + React + TypeScript + Tailwind
docs/adr                        architecture decision records
docs/schema                     export contract documentation and golden example
```

## Prerequisites

Rust (stable, MSVC toolchain) with Visual Studio Build Tools (C++ workload), Node.js 24+,
and the WebView2 runtime.

## Commands

```powershell
cargo check --workspace
cargo test --workspace
cargo clippy --workspace --all-targets
cd apps/desktop; npm install; npm run tauri dev
```

The database lives in `%APPDATA%\com.worklogassistant.desktop\worklog.db`.

## Guarantees

- Tracking never starts automatically and never resumes after a restart.
- No keyboard input, clipboard or screenshots are captured.
- Polls are aggregated into activities; they are never stored individually.
- Window titles pass through privacy rules before they are stored and again when read.
- Window activity is matched to projects from the application name and window title only,
  after privacy rules; nothing is guessed from timing and ambiguous matches stay undecided
  (ADR-0017).

See `docs/adr/` for the design decisions.
