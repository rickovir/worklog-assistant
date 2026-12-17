# ADR-0001: Workspace layout and crate boundaries

- Status: Accepted
- Date: 2026-12-07

## Context

Worklog Assistant is a local-first Windows desktop app (Tauri 2 + React) that tracks
foreground application activity during explicitly started sessions. Later phases add an
exporter, Jira integration, and an MCP server that reads the same SQLite database from a
separate process. The tracking engine must stay independent of Tauri, and all
Windows-specific code must stay in one crate.

## Decision

A virtual Cargo workspace:

```
crates/worklog-core             domain models, config, privacy policy, interfaces (traits), errors
crates/worklog-correlation      time correlation: ledger, categories, suggestions (ADR-0018), no I/O
crates/worklog-credentials      connection tokens in Windows Credential Manager (ADR-0012)
crates/worklog-evidence         development evidence domain model (ADR-0008), no I/O
crates/worklog-git              local Git collector: discovery, safe git.exe runner (ADR-0013)
crates/worklog-github           GitHub REST connector: pull requests, reviews, comments (ADR-0015)
crates/worklog-gitlab           GitLab Self-Managed REST connector: merge requests, notes, approvals (ADR-0016)
crates/worklog-http             pinned HTTPS client (ureq, Windows certificate store) (ADR-0009)
crates/worklog-storage          rusqlite connections, migrations, repositories
crates/worklog-tracker          session lifecycle, polling loop, aggregation, recovery
crates/worklog-windows-monitor  Win32: foreground window, process info, idle, lock state
apps/desktop/src-tauri          worklog-desktop: Tauri commands/events, wiring only
```

Dependency rules:

- `worklog-core` depends on no workspace crate.
- `evidence`, `tracker`, and `windows-monitor` depend only on `core`; `credentials`
  depends on no workspace crate; `storage` depends on `core`, `evidence` (ADR-0010),
  `credentials` (ADR-0012) and `correlation` (ADR-0018); `git` depends on `core`, `evidence` and `storage`
  (ADR-0013); `http` depends only on `credentials` (ADR-0009); `github` and `gitlab`
  depend on `core`, `credentials`, `evidence`, `http` and `storage` (ADR-0015,
  ADR-0016); `correlation` depends on `core` and `evidence` (ADR-0018).
- `tracker` talks to the OS and the database only through traits defined in `core`
  (`Clock`, `ForegroundSource`, `IdleSource`, `ActivityStore`), so it is testable with
  fakes and has no Tauri or Win32 dependency.
- Only `worklog-desktop` depends on Tauri, and it is the only place the crates are wired
  together.

Crates are prefixed `worklog-` because a crate named `core` would shadow Rust's built-in
`core` library.

`exporter`, `jira`, and `mcp-server` are planned but not created in Phase 1; each is added
in the phase that implements it.

Shared dependency versions live in `[workspace.dependencies]` and lints in
`[workspace.lints]`. `unsafe` code is forbidden in every crate except
`worklog-windows-monitor` and the `windows` module of `worklog-credentials` (ADR-0012),
where each `unsafe` block carries a `// SAFETY:` comment.

Tauri is pinned to the 2.x line (`tauri 2.13`, `tauri-build 2.8`, `@tauri-apps/cli@2`,
`@tauri-apps/api@2`) because crates.io's newest release is a 3.0 alpha.

## Consequences

- Business logic is testable without Windows APIs or a UI.
- The future MCP server can depend on `core` + `storage` without pulling in Tauri.
- Adding a crate means adding it under `crates/` (picked up by the `crates/*` glob).
