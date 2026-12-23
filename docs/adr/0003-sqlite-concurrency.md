# ADR-0003: SQLite concurrency across processes

- Status: Accepted
- Date: 2026-12-07
- See also: ADR-0021 (the MCP server, the second process, which uses `OpenMode::Observer`
  and `OpenMode::Immutable` instead of `ReadOnly`)

## Context

The desktop app and the future MCP server are separate processes sharing one SQLite file.
An in-process single-writer thread cannot coordinate them, and the Tauri single-instance
plugin is not a database concurrency mechanism.

## Decision

- **Each process manages its own connections** (`SqliteStore` is one connection; it is
  `Send` but not `Sync`). In the desktop app the tracker thread owns one store, and Tauri
  command handlers open their own.
- **Every connection** sets: `journal_mode = WAL` (persistent; readers never block the
  writer), `busy_timeout = 5000 ms`, `foreign_keys = ON`, `synchronous = NORMAL`.
  Read-only connections (every other `OpenMode`) also set `query_only = ON`.
- **Write transactions use `BEGIN IMMEDIATE`**, taking the write lock up front. A deferred
  transaction that upgrades from read to write can get `SQLITE_BUSY` immediately, which
  `busy_timeout` cannot resolve.
- **Short transactions:** one tracker tick or checkpoint is one small transaction. No
  transaction spans a poll interval or an OS call.
- **`SQLITE_BUSY`/`SQLITE_LOCKED` handling:** after the busy timeout, writes are retried up
  to 3 times with exponential backoff (50, 100, 200 ms), then return `StoreError::Busy`. The
  tracker keeps its in-memory state and writes again on the next tick, so nothing is lost.
- **One active session across processes:** partial unique index
  `ux_one_active_session ON tracking_sessions(status) WHERE status = 'active'`, mapped to
  `StoreError::ActiveSessionExists`. `start_session` checks first inside the immediate
  transaction; the index is the backstop.
- **Migrations** run inside `BEGIN IMMEDIATE` and re-read `PRAGMA user_version`, so
  concurrent first opens apply them once. The desktop app owns migrations
  (`OpenMode::ReadWriteMigrate`); readers refuse an unknown version.
- **Recovery respects live owners:** `recover_interrupted_sessions(stale_before)` only
  closes active sessions whose heartbeat is older than 90 s (3 × checkpoint interval). A
  live tracker in another instance heartbeats every 30 s, so its session is left alone. If
  another instance marks a session interrupted anyway, the owning tracker's next update
  fails (`WHERE status = 'active'`) and it stops instead of writing to a closed session.

## Verification

`crates/worklog-storage/tests/concurrency.rs` re-launches the test binary as separate OS
processes: three processes write 150 transactions each while the parent reads (no rows
lost), and four processes race `start_session` (exactly one wins). Eight threads opening a
fresh file at once migrate it exactly once.

## Consequences

- No reliance on Tauri plugins for data integrity.
- Within 90 s of a crash, starting a new session may report that a session is already
  active; it succeeds once the old heartbeat goes stale.
