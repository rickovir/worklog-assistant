# ADR-0021: A read-only MCP server for Claude

- Status: Accepted. Stages 11.1 to 11.3 implemented (the server and its four tools); the
  prompt, the schema resource (11.4) and the user documentation (11.5) are open. Paused after
  11.2 on 2026-12-19 for Stage 13 (ADR-0022, Jira worklogs inside the app) and resumed after
  it on 2026-12-21
- Date: 2026-12-17
- Builds on: ADR-0003 (read-only connections, WAL), ADR-0007 (export contract),
  ADR-0019 (approved entries, 1.1), ADR-0020 (development activity, 1.2)
- Proposal: `docs/proposals/phase-5-mcp-server.md` (decisions A–H answered 2026-12-16;
  §13 updated for Stage 12 on 2026-12-17)

## Context

You want Claude Desktop and Claude Code to help draft ticket worklogs from your recorded
work and your approved Day review entries, without exporting a file each time. The
export contract (schema 1.x) already says what may leave the app and how to read it.

## Decisions

### A separate, read-only process

- `worklog-mcp.exe`, a binary of the new crate `crates/worklog-mcp`, speaks MCP over
  **stdio** to the client that starts it. No HTTP listener, port or network access; logs
  go to stderr only. It lives exactly as long as the client keeps it and does nothing
  between calls.
- It reads the database (decision A) with `OpenMode::ReadOnly`, opened per tool call
  and closed when the call ends, in **one read snapshot per call**. No connection or
  transaction is held between calls, so WAL checkpoints are never stalled. A missing
  database is an error, never a new file; an unknown schema version asks you to update
  the server.
- It never starts tracking and never writes: no write method of the store is called, and
  every tool is annotated read-only, idempotent and closed-world. It does not link the
  tracker, the Windows monitor, credentials, HTTP or the Git/GitHub/GitLab connectors.
- The database path is fixed at start (`--db`, or the app's folder under `%APPDATA%`);
  tools take no path.

### One contract

- Every response is built from the export document (decision F): `worklog_exporter::
  document_from_store(store, days, tz, options, contents)` is the one function from a
  read snapshot to a 1.0, 1.1 or 1.2 document, used by the desktop export and the server
  alike. It lives in `worklog-exporter`, which now depends on `worklog-storage`;
  storage still never depends on the exporter.
- Tools take local dates and the 31-date limit of `DateRange`, in the OS time zone, as
  the export does (ADR-0006).

### Surface (decisions E and H)

Four tools, `get_status`, `list_days`, `get_entries` and `get_day` (with a paged
timeline), a prompt `draft_worklogs` and the schema document as a resource. Responses
stay under a 48 KiB budget, with explicit `truncated` markers.

### Exposure (decisions B, C, D and Stage 12 G)

- Window titles follow the app's title setting, as in the export;
  `--exclude-window-titles` hides them for MCP only.
- Notes on approved entries are included; `--exclude-notes` turns them off.
- Your development activity (ADR-0020) is served only with
  `--include-development-activity`, off by default; without it no event is read.
- The flags live in the client configuration you write; `get_status` reports what is
  exposed. Whatever a tool returns goes to Claude, i.e. to Anthropic's API.

### SDK (decision G)

`rmcp` (the official Rust SDK), its minor version pinned (3.16), without default features.
All logic that shapes responses is plain Rust without `rmcp`, so an SDK change touches
only the server module and `main.rs`.

The program logs its own events only (tool, outcome, duration) and ignores `RUST_LOG`,
because the SDK logs arguments and responses and clients keep a server's stderr in files.

## Consequences

- Claude can read any day while the server is configured: access is standing, unlike a
  file export. Removing the server from the client configuration ends it.
- The desktop export and the server cannot drift apart: they share one builder and the
  golden files protect it.
- Packaging the binary with the app and writing client configuration from the app are
  left for later.
