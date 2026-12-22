# ADR-0007: JSON export contract

- Status: Accepted
- Date: 2026-12-07

## Context

Phase 3 exports recorded activity to a JSON file. The file will later be read by an MCP
server used by Claude Desktop and Claude Code to draft Jira worklogs, so its format is a
data contract that must stay stable, privacy-safe and unambiguous.

## Decisions

### Ownership

- The format is defined by `worklog_exporter::v1`, separate from the domain types in
  `worklog-core`. Domain refactors cannot change the file by accident.
- `build_export` turns one read snapshot into the document. It reuses
  `worklog_core::build_daily_dashboard` per day, so every total matches the dashboard
  (ADR-0006). The live tail is **not** applied: exports contain stored data only.
- The schema is documented in `docs/schema/activity-export-v1.md`, with a golden example
  file that a test regenerates and compares.

### Versioning

- `schema` is `worklog-assistant/activity-export`; `schemaVersion` is `"MAJOR.MINOR"`.
- Minor versions only add optional fields or values of open enums (timeline `type`, idle
  `reason`, app `kind`). Nothing is removed, renamed, retyped or given a new meaning.
- Anything else is a new major version.
- Consumers ignore unknown fields, skip unknown timeline types, and refuse other majors.
- Version 1.1 (ADR-0019) is the first minor version: it adds your approved entries as
  optional fields. 1.0 stays producible and its golden file is unchanged.

### Representation

- Instants: RFC 3339, UTC, exactly three fractional digits, `Z`.
- Durations: integer milliseconds in fields ending in `Ms`. No floating-point numbers.
- Local dates: `YYYY-MM-DD`. Each day carries its UTC window and the UTC offset at both
  ends; the IANA zone name is included when known.
- Every date of the range is present, including days without activity.
- Range session counts are of distinct sessions (a session crossing midnight counts once).

### Privacy

- Activities come from `worklog-storage`, which re-applies the current privacy policy on
  read. The exporter additionally drops identity from any excluded activity and titles
  from any non-`full` activity.
- PID and executable path are never exported in v1. Privacy rule patterns are never
  exported; only the title mode and counts of enabled rules.

### Ranges and consistency

- At most 31 local dates per export. Dates are inclusive and resolved to UTC windows once.
- `SqliteStore::export_snapshot` reads sessions, activities, idle periods and the privacy
  policy in one read transaction on a read-only connection.

### Writing files

- The Save dialog is opened by the Rust side (`tauri-plugin-dialog`); the webview never
  supplies a path.
- The file is written to a temporary file in the destination folder, flushed with
  `sync_all`, then renamed over the destination (`std::fs::rename`, a replace-if-exists
  rename on Windows). The existing file is never deleted first; the temporary file is
  removed on failure.

## Consequences

- One implementation of the contract; the MCP server builds its answers from
  the same document instead of parsing files (ADR-0021).
- Any format change shows up as a failing golden-file test.
- Adding executable paths or other identity later is a compatible minor change; removing
  data after release would not be, which is why v1 starts minimal.
