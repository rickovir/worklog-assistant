# ADR-0002: Window-title privacy

- Status: Accepted
- Date: 2026-12-07

## Context

Full window titles are valuable for activity analysis and Jira mapping, but they can
contain sensitive text (email subjects, document names, chat partners). Data will later be
exposed to AI agents through an MCP server running in a separate process.

## Decision

- **Policy in `worklog-core`** (`PrivacyPolicy`): a global title mode (`full` default,
  or `redacted`) plus user rules. Rules match a process name (case-insensitive, `.exe`
  optional), an executable path (case-insensitive; a trailing `\` or `/` matches a
  folder), or a title substring (case-insensitive). Actions: `exclude` or `redact_title`.
  Precedence: `exclude` > `redact_title` > keep; the global `redacted` mode acts as a
  `redact_title` on everything.
- **Before persistence:** the tracker passes every observation through
  `PrivacyPolicy::sanitize`. Raw titles of redacted or excluded windows never reach SQLite.
  - Redacted: process name and path kept, `window_title` NULL, `title_state = 'redacted'`.
  - Excluded: pid, process name, path and title all NULL, `title_state = 'excluded'`; the
    time span is still recorded so session time adds up.
  - Blank titles are `unavailable`, not `redacted`.
- **On read:** `SqliteStore::activities` re-applies the *current* policy via
  `PrivacyPolicy::filter_stored`, so a rule added later also hides older rows from the UI
  and from MCP. It can only remove information, never restore it.
- **Shared configuration:** rules (`privacy_rules`) and the title mode (`settings`) live in
  the database so every process applies the same policy.
- The schema enforces the invariants with CHECK constraints (a non-`full` row cannot carry
  a title; an `excluded` row cannot carry process identity).
- The tracker reloads the policy at session start and at every checkpoint (30 s), so rule
  changes apply to a running session within one checkpoint.

## Consequences

- Full-title recording remains available but is never mandatory.
- MCP must read only through `worklog-storage` query functions, never raw SQL.
- Known gap: rules added later hide but do not erase stored data. A purge command is out of
  Phase 1 scope.
