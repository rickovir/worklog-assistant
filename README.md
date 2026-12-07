# Worklog Assistant

Local-first Windows desktop app that records foreground application activity during
explicitly started tracking sessions. Later phases expose the data to Claude Desktop and
Claude Code through MCP to draft Jira worklogs.

Phase 1 status: tracking engine, storage, Windows monitoring and a minimal validation UI.

## Layout

```
crates/worklog-core             domain models, config, privacy policy, ports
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
