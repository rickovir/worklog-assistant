# Worklog Assistant

Local-first Windows desktop app that records foreground application activity during
explicitly started tracking sessions. Later phases expose the data to Claude Desktop and
Claude Code through MCP to draft Jira worklogs.

Status: Phase 1 (tracking engine, storage, Windows monitoring) and Phase 2 (daily
dashboard) are implemented.

The dashboard shows one local calendar day at a time: tracked, active and idle time, the
number of sessions (interrupted ones flagged), time per application, the active/idle
split, and a timeline per session with sleep gaps. Navigate with previous/next, Today,
or the date picker. Day boundaries and all totals are computed in Rust (ADR-0006).

## Layout

```
crates/worklog-core             domain models, config, privacy policy, ports, daily reporting
crates/worklog-storage          SQLite (rusqlite): migrations, repositories, concurrency
crates/worklog-tracker          session lifecycle, aggregation, recovery (no Tauri/Win32)
crates/worklog-windows-monitor  Win32 foreground window, process, idle, lock
apps/desktop                    Tauri 2 + React + TypeScript + Tailwind
docs/adr                        architecture decision records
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

See `docs/adr/` for the design decisions.
