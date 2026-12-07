# Database

Worklog Assistant stores everything in one local SQLite file. This document describes
the schema as implemented (schema version **1**, migration `0001` in
`crates/worklog-storage/src/migrations.rs`). The DDL below was taken from a live database
(`sqlite_master`). Design rationale is in ADR-0003 (concurrency), ADR-0004 (schema) and
ADR-0005 (tracking semantics).

## Location

`%APPDATA%\com.worklogassistant.desktop\worklog.db` (Tauri's app data directory), plus
the WAL side files `worklog.db-wal` and `worklog.db-shm`.

## Conventions

- **Timestamps:** UTC, milliseconds since the Unix epoch, `INTEGER`. Never local time.
- **Ids:** `INTEGER PRIMARY KEY` row ids; wrapped in Rust newtypes (`SessionId`,
  `ActivityId`, `IdlePeriodId`, `PrivacyRuleId`).
- **Enumerations:** lowercase `TEXT` with `CHECK` constraints; the same strings are used
  in JSON sent to the frontend.
- **Open segments:** the activity or idle period currently being extended has
  `ended_at` = its last checkpoint (never `NULL`), so every row has a valid end even
  after a crash.

## Connection settings

Set on every connection by `worklog-storage` (`connection.rs`):

| Setting | Value | Why |
|---|---|---|
| `journal_mode` | `WAL` (persistent in the file) | Readers in other processes never block the writer |
| `busy_timeout` | 5000 ms | Wait for locks instead of failing immediately |
| `foreign_keys` | `ON` | Enforce `session_id` references |
| `synchronous` | `NORMAL` | Safe with WAL; fewer fsyncs |
| `query_only` | `ON` for `OpenMode::ReadOnly` only | Read-only consumers (future MCP server) cannot write |

Writes use `BEGIN IMMEDIATE`, one short transaction per tracker tick or command, with up
to 3 retries (50/100/200 ms backoff) after `SQLITE_BUSY`/`SQLITE_LOCKED`.

## Schema versioning

`PRAGMA user_version` holds the schema version. `OpenMode::ReadWriteMigrate` (the desktop
app) applies pending migrations inside one `BEGIN IMMEDIATE` transaction that re-reads the
version first, so concurrent first opens migrate once. `OpenMode::ReadOnly` refuses any
version other than the one it was built for. Released migrations are never edited; changes
are appended as new migrations with an ADR.

## Tables

### `tracking_sessions`

One row per explicitly started session.

```sql
CREATE TABLE tracking_sessions (
    id                INTEGER PRIMARY KEY,
    started_at        INTEGER NOT NULL,
    ended_at          INTEGER,
    last_heartbeat_at INTEGER NOT NULL,
    status            TEXT    NOT NULL CHECK (status IN ('active', 'stopped', 'interrupted')),
    CHECK (ended_at IS NULL OR ended_at >= started_at),
    CHECK (last_heartbeat_at >= started_at),
    CHECK ((status = 'active') = (ended_at IS NULL))
);
CREATE UNIQUE INDEX ux_one_active_session
    ON tracking_sessions (status) WHERE status = 'active';
```

| Column | Meaning |
|---|---|
| `started_at` | When the user pressed Start |
| `ended_at` | End of the session; `NULL` exactly when `status = 'active'` |
| `last_heartbeat_at` | Last reliable observation persisted (updated on every transition and every 30 s checkpoint) |
| `status` | `active` (running), `stopped` (user pressed Stop), `interrupted` (app exited or crashed without Stop) |

- `ux_one_active_session` allows at most one active session across **all** processes
  sharing the file. A conflicting insert surfaces as `StoreError::ActiveSessionExists`.
- Sessions are never resumed. An `interrupted` session stays interrupted.

### `activities`

Contiguous spans with the same privacy-filtered foreground application and window title.

```sql
CREATE TABLE activities (
    id              INTEGER PRIMARY KEY,
    session_id      INTEGER NOT NULL REFERENCES tracking_sessions (id) ON DELETE CASCADE,
    started_at      INTEGER NOT NULL,
    ended_at        INTEGER NOT NULL,
    pid             INTEGER,
    process_name    TEXT,
    executable_path TEXT,
    window_title    TEXT,
    title_state     TEXT    NOT NULL
        CHECK (title_state IN ('full', 'redacted', 'excluded', 'unavailable')),
    CHECK (ended_at >= started_at),
    CHECK (title_state = 'full' OR window_title IS NULL),
    CHECK (title_state <> 'excluded'
           OR (pid IS NULL AND process_name IS NULL AND executable_path IS NULL))
);
CREATE INDEX ix_activities_session_start ON activities (session_id, started_at);
```

| Column | Meaning |
|---|---|
| `pid` | Process id of the foreground window's owner; `NULL` only when excluded |
| `process_name` | Executable file name (e.g. `Code.exe`); `NULL` when the process could not be queried (protected/elevated/exited) or when excluded |
| `executable_path` | Full executable path; same `NULL` rules as `process_name` |
| `window_title` | Window title; stored **only** when `title_state = 'full'` |
| `title_state` | `full` (title stored), `redacted` (global title mode or a `redact_title` rule), `excluded` (an `exclude` rule; only the time span is kept), `unavailable` (window had no readable title) |

Microsoft Store (UWP) apps are recorded as `ApplicationFrameHost.exe` in Phase 1.

### `idle_periods`

Spans classified as idle. Kept separate from `activities`.

```sql
CREATE TABLE idle_periods (
    id         INTEGER PRIMARY KEY,
    session_id INTEGER NOT NULL REFERENCES tracking_sessions (id) ON DELETE CASCADE,
    started_at INTEGER NOT NULL,
    ended_at   INTEGER NOT NULL,
    reason     TEXT    NOT NULL CHECK (reason IN ('inactivity', 'locked')),
    CHECK (ended_at >= started_at)
);
CREATE INDEX ix_idle_periods_session_start ON idle_periods (session_id, started_at);
```

| `reason` | Starts | Ends |
|---|---|---|
| `inactivity` | At the last input once no input for 5 min (never before the open segment or the end of a sleep gap) | At the first new input |
| `locked` | At the first observation that sees the workstation locked | At the first observation after unlock |

### `privacy_rules`

User-defined rules shared by every process.

```sql
CREATE TABLE privacy_rules (
    id         INTEGER PRIMARY KEY,
    match_kind TEXT    NOT NULL
        CHECK (match_kind IN ('process_name', 'executable_path', 'title_contains')),
    pattern    TEXT    NOT NULL CHECK (length(trim(pattern)) > 0),
    action     TEXT    NOT NULL CHECK (action IN ('exclude', 'redact_title')),
    enabled    INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    created_at INTEGER NOT NULL
);
```

| `match_kind` | Matches |
|---|---|
| `process_name` | Executable name, case-insensitive; `slack` also matches `slack.exe` |
| `executable_path` | Full path, case-insensitive; a pattern ending in `\` or `/` matches everything under that folder |
| `title_contains` | Case-insensitive substring of the window title |

Precedence when several enabled rules match: `exclude` > `redact_title` > keep.

### `settings`

```sql
CREATE TABLE settings (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
) WITHOUT ROWID;
```

| Key | Values | Default when absent |
|---|---|---|
| `title_mode` | `full`, `redacted` | `full` |

## Invariants

Enforced by constraints (C) or by the tracker and its tests (T):

1. At most one `active` session across all processes. (C)
2. `ended_at IS NULL` ⇔ `status = 'active'`. (C)
3. Every activity and idle period has `ended_at ≥ started_at`. (C)
4. A non-`full` activity never stores a title; an `excluded` activity never stores process
   identity. (C)
5. Within a session, activities and idle periods never overlap. (T)
6. Sleep/hibernate gaps (more than `max(3 × poll interval, 10 s)` between observations) are
   recorded as neither activity nor idle time. (T)
7. Individual polls are never stored; one row spans many polls. (T)

## Privacy on write and on read

- **Write:** the tracker applies the policy (title mode + enabled rules) before anything is
  persisted, so raw titles of redacted or excluded windows never reach the file.
- **Read:** `SqliteStore::activities` re-applies the *current* policy, so rules added
  later also hide older rows from the UI and from the future MCP server. Re-application only
  removes information. Older rows are hidden, not erased.
- Consumers (UI, MCP) must read through `worklog-storage`, never with raw SQL.

## Recovery

At startup, and before each new session, sessions still `active` whose
`last_heartbeat_at` is more than 90 s old are set to `interrupted` with
`ended_at = last_heartbeat_at`. Their segments are clamped to that time. A live tracker
heartbeats every 30 s, so sessions owned by another running instance are left alone.

## Read queries for reports

`SqliteStore::export_snapshot(start, end)` loads, in **one** read transaction, the privacy
policy and the rows overlapping a UTC window `[start, end)`; `day_records` (ADR-0006, the
dashboard) returns the rows of the same snapshot, and the JSON export (ADR-0007) uses the
whole snapshot so every day of a range is read consistently. No schema change was needed:

| Rows | Condition |
|---|---|
| Sessions | `started_at < end AND (status = 'active' OR coalesce(ended_at, last_heartbeat_at) > start OR started_at >= start)` |
| Activities, idle periods | Belong to one of those sessions, `started_at < end`, and `ended_at > start` (or the session is active, so a live tail can extend its open segment) |

The segment queries use `ix_activities_session_start` and `ix_idle_periods_session_start`
(checked by a test with `EXPLAIN QUERY PLAN`). Activities have the current privacy policy
re-applied. Clipping to the day and all totals are computed in `worklog_core::reporting`,
not in SQL, so rules added later hide rows before they are counted.

## Inspecting the database

Read-only, while the app may be running:

```powershell
python -c "import sqlite3,sys; c=sqlite3.connect('file:'+sys.argv[1]+'?mode=ro', uri=True); print(c.execute('select id,status from tracking_sessions').fetchall())" "$env:APPDATA\com.worklogassistant.desktop\worklog.db"
```

Times can be converted with `datetime(started_at / 1000, 'unixepoch')` in SQL.
