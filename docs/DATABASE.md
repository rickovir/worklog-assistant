# Database

Worklog Assistant stores everything in one local SQLite file. This document describes
the schema as implemented (schema version **9**: migrations `0001` to `0009` in
`crates/worklog-storage/src/migrations.rs`). The v1 DDL below was taken from a live
database (`sqlite_master`). Design rationale is in ADR-0003 (concurrency), ADR-0004
(schema), ADR-0005 (tracking semantics), ADR-0008 (evidence model), ADR-0010 (evidence
storage and migration safety), ADR-0011 (evidence provenance), ADR-0012 (credential
storage), ADR-0013 (local Git collector), ADR-0014 (project mapping), ADR-0015 (GitHub
connector), ADR-0017 (window context resolver) and ADR-0018 (time correlation).

## Location

`%APPDATA%\com.worklogassistant.desktop\worklog.db` (Tauri's app data directory), plus
the WAL side files `worklog.db-wal` and `worklog.db-shm`, and one verified backup per
schema upgrade (`worklog.db.pre-v<N>.bak`, see [Schema versioning](#schema-versioning)).

Debug builds are a separate app and use `%APPDATA%\com.worklogassistant.desktop.dev\worklog.db`
(ADR-0024). `worklog-mcp` reads the first folder unless it is started with `--db`.

Before it opens or creates anything there, the app checks that Windows does not redirect
`worklog.db`, `-wal` or `-shm` into a package's private storage
(`…\Packages\<name>\LocalCache`), as it does for programs started by Claude Desktop, and that new
files would not go there. Otherwise it refuses to start: mixing two copies loses rows (ADR-0021).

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
| `query_only` | `ON` for every mode but `ReadWriteMigrate` | Readers cannot write; the MCP server uses `Observer` and `Immutable` (ADR-0021) |

Writes use `BEGIN IMMEDIATE`, one short transaction per tracker tick or command, with up
to 3 retries (50/100/200 ms backoff) after `SQLITE_BUSY`/`SQLITE_LOCKED`.

## Schema versioning

`PRAGMA user_version` holds the schema version. `OpenMode::ReadWriteMigrate` (the desktop
app) applies pending migrations inside one `BEGIN IMMEDIATE` transaction that re-reads the
version first, so concurrent first opens migrate once. Every other mode refuses any
version other than the one it was built for. Released migrations are never edited; changes
are appended as new migrations with an ADR.

All pending migrations and the version update run in **one** transaction: a failure
rolls everything back and the database stays at its old version. Before upgrading an
existing database, `ReadWriteMigrate` writes `worklog.db.pre-v<N>.bak` with `VACUUM INTO`
(never overwriting an earlier backup; `-2`, `-3`, … are used instead) and verifies it on
a separate connection: `integrity_check` is `ok`, the `user_version` matches, and every
table equals the database row for row. If verification fails the backup is removed and
nothing is migrated. Restore: close the app, copy the `.bak` over `worklog.db`, delete
any leftover `-wal`/`-shm`. See ADR-0010. If the database is newer, locked or cannot be backed up,
the app shows a message and exits (ADR-0024).

| Version | Migration | Adds |
|---|---|---|
| 1 | `0001` | Tracking: sessions, activities, idle periods, privacy rules, settings |
| 2 | `0002` | Development evidence (tables below); v1 tables untouched |
| 3 | `0003` | Evidence provenance: observation tables; `evidence_revisions` rebuilt without `source_id`; one local Git source (ADR-0011) |
| 4 | `0004` | Local Git collector configuration and repository status (ADR-0013); no existing table altered |
| 5 | `0005` | Project mapping (ADR-0014): `projects` gains `description`, `archived_at`, `updated_at`; one project per repository; `project_aliases`. Interpretation tables only |
| 6 | `0006` | Repositories a provider connection syncs (ADR-0015); sync configuration only |
| 7 | `0007` | Manual project assignments of window activity (ADR-0017); interpretation only |
| 8 | `0008` | Activity category rules (ADR-0018); configuration only, no existing table altered |
| 9 | `0009` | Your worklog decisions (ADR-0018): allocations, their slices and evidence references, an append-only audit log; no existing table altered |
| 10 | `0010` | The Jira connection and worklogs posted to Jira (ADR-0022); no existing table altered |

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
| `claude_path` | Full path of a `claude.exe` (ADR-0022) | Claude Code is looked for |
| `claude_model` | Model alias or name for drafts | `sonnet` |
| `tray_hint_shown` | `true` once the "still running" message was shown (ADR-0023) | Not shown yet |

## Evidence tables (migrations 0002 and 0003)

Exact DDL is in `migrations.rs`. Timestamps follow the conventions above. No table holds a
secret, a token or a credential-bearing URL.

| Table | Kind | Contents |
|---|---|---|
| `evidence_sources` | Configuration | One connection: `local_git`, `github` (`github.com`) or one `gitlab` instance (`base_url`, `https://` only); your account id and login; the Credential Manager name (`WorklogAssistant/<provider>/<connection-id>`, unique; debug builds store the same text and keep the token under `WorklogAssistant-dev/…`, ADR-0024), never the secret: the token is in the Windows Credential Manager (ADR-0012). |
| `remote_repositories` | Configuration | Repository identity `host`, `port` (`NULL` = default), `path`, all normalised; unique on `(host, ifnull(port, 0), path)`. Optional provider facts (`provider`, `instance`, `provider_repo_id`, `fork_parent_id`). `excluded` flag. |
| `local_clones` | Configuration | A worktree: `worktree_key` (normalised path, unique), path, Git dir, `root_commits` (JSON array, a hint only), `excluded` flag. |
| `clone_remotes` | Configuration | Remote name → remote repository, per clone. |
| `projects` | Interpretation | Name (unique, case-insensitive; the app also folds non-ASCII case). *0005:* `description` (optional, ≤ 2000 characters), `archived_at` (`NULL` while active), `updated_at`. |
| `project_repositories` | Interpretation | Project → a remote repository or a local-only clone (exactly one). *0005:* a repository belongs to at most one project (partial unique indexes on `remote_repository_id` and on `local_clone_id`). |
| `evidence_project_overrides` | Interpretation | Your manual assignment of one item to a project; wins over repository links. |
| `evidence_items` | Source evidence | Stable identity: `uid` (unique), `kind`, `provider`, `external_id`. **Insert-only** (trigger). |
| `evidence_revisions` | Source evidence | One row per distinct content of an item, shared by every source that observed it: `data` (the domain revision as JSON, re-validated with its SHA-256 `content_hash` on read) and query copies (`occurred_at`, `remote_repository_id`, `change_request_uid`, `actor_is_self`, `privacy_class`). Unique `(evidence_id, content_hash)`. **Insert-only** (trigger). |
| `evidence_observations` | Sync metadata (provenance) | Per item and source: the revision this source currently observes, first/last seen, last run, and the provider repository it was seen in (`NULL` for local Git). |
| `revision_observations` | Sync metadata (provenance) | Per revision and source: this source observed this revision, first/last seen. A revision with no row is observed by no source. |
| `evidence_state` | Sync metadata | Per item: current revision (the most recently observed one) (composite FK to a revision of the same item), `last_seen_at`, last run, `present` / `not_seen_since`. |
| `sync_runs` | Sync metadata | One collection run: status `running`/`ok`/`partial`/`failed`, counters, a short `error_code` (never a response body). |
| `sync_cursors` | Sync metadata | Resume point per source and scope. |
| `clone_sightings` | Sync metadata | Commit seen in a clone on a ref, first and last seen. |

## Local Git collector tables (migration 0004)

| Table | Kind | Contents |
|---|---|---|
| `git_scan_roots` | Configuration | Folders scanned for repositories: `path_key` (normalised, primary key), path as entered. |
| `git_manual_repositories` | Configuration | Repositories you added by hand, same shape. |
| `git_identities` | Configuration | One row per address of yours (lowercase, primary key): `sources` (JSON array of `IdentitySource`), `enabled`. Repository-config addresses start switched off. |
| `evidence_settings` | Configuration | Key/value; `retention` holds `RetentionSettings` JSON (bodies off when absent). |
| `git_repositories` | Sync metadata | Per repository folder: `clone_id` (when readable), `status` (`ok`/`unreadable`/`failed`/`excluded`/`missing`), `error_code` + actionable `error_detail` (only for unreadable/failed, enforced by `CHECK`), HEAD (`branch`/`detached`/`unborn`, ref, sha), worktree count, commits added, last sync, last success. |

The local Git cursor lives in `sync_cursors` (scope `clone:<worktree key>`): the tips
collected, the clone's row id and a fingerprint of the enabled identities and body
setting (ADR-0013).

## Project mapping tables (migration 0005)

| Table | Kind | Contents |
|---|---|---|
| `project_aliases` | Interpretation | An alias you gave a project: `kind` (`name`, `folder`, `title_keyword`), `value` as entered (≤ 100 characters), `match_key` (normalised), unique per `(project_id, kind, match_key)`. The same alias on two projects is allowed and then never decides between them. |

Migration 0005 keeps the oldest link if a repository was linked to several projects
through the storage API before (there was no UI for it). Deleting a project cascades to
its repository links, aliases and manual overrides; evidence is never touched. Since
migration 0009 a project any worklog decision uses cannot be deleted (it is archived
instead). Which
project an item belongs to is computed when read (ADR-0014).

## GitHub connector table (migration 0006)

| Table | Kind | Contents |
|---|---|---|
| `source_repositories` | Configuration + sync metadata | The repositories chosen for a hosted connection: `source_id` → `evidence_sources` and `remote_repository_id` → `remote_repositories` (both `ON DELETE CASCADE`, primary key on the pair, `WITHOUT ROWID`), `added_at`; last sync `last_sync_at`, `last_ok_at`, `status` (`ok`/`partial`/`failed`), `error_code` (1–64 characters) and actionable `error_detail` (≤ 500), `pull_requests_seen`, `items_recorded`. `CHECK`s: a status exists exactly when a sync happened, and a non-`ok` status has a code. Index on `remote_repository_id`. |

Removing a connection or forgetting a repository removes its rows. An excluded
repository cannot be chosen. The GitHub cursor lives in `sync_cursors` (scope
`github:repo:<GitHub repository id>`): the 30-day floor, the newest fully processed
`updated_at` and a fingerprint of the account, body setting and identities (ADR-0015).
No token, email or body of another person is stored.

The GitLab connector (ADR-0016) adds no tables. Chosen projects use
`source_repositories` (`pull_requests_seen` counts merge requests). Its cursors live in
`sync_cursors`: scope `gitlab:project:<GitLab project id>` (same shape as GitHub's, the
fingerprint also covering the instance's approval capabilities) and scope
`gitlab:instance` (the reported version, whether `approved_at` is returned, and whether
the approval system-note wording was confirmed). These are bookkeeping, never evidence.

Deleting an evidence item cascades to its revisions, state, observations, sightings and
override. `evidence_sources` allows at most one `local_git` row. Exclusion and forgetting
are described in ADR-0010; source removal (only that source's observations) in ADR-0011.

## Window context table (migration 0007)

| Table | Kind | Contents |
|---|---|---|
| `activity_project_overrides` | Interpretation | Your manual assignment of one activity to a project: `activity_id` (primary key) → `activities`, `project_id` → `projects` (both `ON DELETE CASCADE`), `created_at`. Index on `project_id`. |

Everything else about window context (which repository and project an activity's title
points at, and why not) is computed when read and never stored (ADR-0017). The
`activities` rows are referenced, never altered.

## Category rule table (migration 0008)

| Table | Kind | Contents |
|---|---|---|
| `activity_category_rules` | Configuration | A rule mapping an application or a window-title keyword to a category: `match_kind` (`process_name` or `title_keyword`), `pattern` as entered (at most 100 characters), `match_key` (lowercase, without `.exe` for applications; the title words joined by spaces for keywords), `category` (one of the six rule targets; never `unclassified`), `enabled`, `origin` (`user` or `starter`), `created_at`, `updated_at`. `UNIQUE (match_kind, match_key)`. |

No category is stored for any activity: categories are computed when read from the
enabled rules and the privacy-filtered rows (ADR-0018). Starter rules are inserted only
when you ask, switched off. No other table references this one.

## Worklog decision tables (migration 0009)

| Table | Kind | Contents |
|---|---|---|
| `allocations` | Decision | One decision of yours: `local_date` (`YYYY-MM-DD`), the `time_zone` and `utc_offset_minutes` it was made in, `project_id` → `projects` (`ON DELETE RESTRICT`, nullable), `category` (one of the seven categories or NULL), `note` (≤ 2000), `status` (`draft`, `approved`, `rejected`), `origin` (`suggestion`, `suggestion_edited`, `manual`, `unobserved_manual`), `suggestion_id` (64 hex characters, only for suggestion origins), `unobserved_start`/`unobserved_end` (exactly for `unobserved_manual`, end after start), `basis` (JSON: how each slice was read when decided; ids and codes only, never titles), `engine_version`, `created_at`, `updated_at`, `approved_at` (set exactly when approved). Indexes on `local_date` and `project_id`. |
| `allocation_slices` | Decision | The time ranges it covers: `allocation_id` (`ON DELETE CASCADE`), `source_kind` (`activity`, `idle`), `source_id`, `start_ms`, `end_ms` (end after start). **No foreign key to the activity rows**: those keep their own deletion behaviour, and a slice whose row is gone or no longer contains it is shown as orphaned when read. Primary key `(allocation_id, source_kind, source_id, start_ms)`; index on `(source_kind, source_id)`. |
| `allocation_evidence` | Decision | Your events it refers to, by evidence uid (no foreign key, so a re-sync or a purge never removes a decision); primary key on the pair. |
| `allocation_events` | Audit | One row per change: `allocation_id` (no foreign key, so history outlives a deleted draft), `related_ids` (JSON array: the new entry of a split, the entries a merge absorbed), `at`, `action` (`create`, `edit`, `split`, `merge`, `approve`, `reject`, `reopen`, `delete_draft`), `before`/`after` JSON snapshots. Triggers abort any `UPDATE` or `DELETE`: append-only. |

Rules SQL cannot express are checked by the storage layer inside the same write
transaction, and a refused change rolls back completely (an approval of several entries
is all or nothing): a slice lies inside the local day and inside its row, its session is
not running, and draft and approved slices of one row never overlap; unobserved time
never overlaps a recorded activity or idle period, another unobserved entry, or a
running session; approved entries cannot be changed or deleted until reopened; the
project exists and is not archived. Rejected entries take no time. JSON Export 1.0 is
unchanged; an export with entries (schema 1.1, ADR-0019) only reads these tables (see
[Read queries for reports](#read-queries-for-reports)), and the activity, idle, session
and evidence rows are only read.

## Jira tables (migration 0010)

| Table | Kind | Contents |
|---|---|---|
| `jira_connections` | Configuration | The one Jira Cloud connection: `site` (`demo.atlassian.net`), `cloud_id` (required for a token with scopes), `auth_kind` (`scoped`, `classic`), `account_id` and `account_name` as Jira reported them, the account's `email`, `credential_name` (`WorklogAssistant/jira/<site>`, unique), never the token (ADR-0012), the ticket query `jql` (1–2000 characters) and `created_at`. The storage layer allows one row. |
| `jira_worklogs` | Decision + sync metadata | One worklog sent to Jira: `connection_id` (`ON DELETE SET NULL`, so worklogs outlive the connection), `site` (says where it is once the connection is gone), `post_id` (random, unique, also stored in Jira), `issue_key`, `local_date`, `started` (text as sent, with its UTC offset), `seconds`, `comment`, `state` (`pending`, `posted`, `failed`, `unknown`, `removed`), `worklog_id` (Jira's; required when posted, and kept from then on), `http_status` (Jira's last answer to adding or removing it), `created_at`, `updated_at`. Indexes on `connection_id` and `local_date`. |
| `jira_worklog_entries` | Decision | The approved entries a worklog covers: `jira_worklog_id` (`ON DELETE CASCADE`), `allocation_id` (no foreign key, as for slices; ids are never reused) and `entry_updated_at`, the entry's `updated_at` when it was sent. Primary key on the pair, `WITHOUT ROWID`; index on `allocation_id`. |

The connection's row and its token change together in one write transaction
(`jira.rs`): a failure while adding deletes the new token, a failure while replacing puts
the earlier one back, and removing deletes the token first. Tickets are never stored, and
neither the JSON export nor `worklog-mcp` reads these tables.

A worklog is saved as `pending` before it is sent (`jira_worklogs.rs`). `pending`, `posted`
and `unknown` worklogs are live, and the transaction that saves one refuses it when:

- an entry is in a live worklog already;
- an entry is not approved any more, or was approved again after it was read
  (`approved_at` differs);
- the connection is gone or belongs to another site. Its row id alone is not enough, since
  SQLite gives it again to the next connection.

| From | To | When |
|---|---|---|
| `pending` | `posted`, `failed`, `unknown` | Jira answered, or did not. What is still `pending` when the app starts becomes `unknown` |
| `unknown`, no `worklog_id` | `posted`, `failed` | A check found it in Jira, or did not |
| `posted` | `unknown`, keeps `worklog_id` | Its removal is about to be sent |
| `unknown` with `worklog_id` | `removed`, `posted`, `unknown` | Jira's answer to the removal, or a check: it is gone, it is still there, or nobody knows |

So `worklog_id` tells the two kinds of `unknown` apart: perhaps never added, or perhaps
removed. `failed` and `removed` are final and free the entries; their rows stay as history.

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
8. Evidence items and revisions are never updated; a changed snapshot adds a revision and
   an identical one adds nothing. (C, T)
9. An item's current revision, and every observation's revision, is one of its own
   revisions. (C)
10. Migration 0002 and later never modify the v1 tables. (T)
11. Removing a source deletes only its observations; evidence and revisions another
    source observes are kept. (T)
12. `allocation_events` is append-only, and every change to a decision writes exactly
    one event in the same transaction. (C, T)
13. Slices of draft and approved decisions never overlap for one row. (T)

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

The SQL of these reads lives in helpers that take a connection and open no transaction
of their own (`record_snapshot_in`, `records_in`, `privacy_policy_in`, and for the Day
review `allocations_touching_in`, the category rules, `current_evidence_between_in` and
`projects_in`), so several of them can share one outer read transaction
(`SqliteStore::read_snapshot`, a deferred transaction: with WAL the first read fixes the
snapshot and never blocks the writer). `export_snapshot` and `day_review_data` each run
in one such transaction. Window-context and evidence-project resolution read on the
store's own connection, which is the same connection, so they are inside it too.

**Export with entries (ADR-0019, Stage 10.2).** `SqliteStore::entries_snapshot(days)`
reads, in **one** read transaction, for the resolved day windows of an export:

| Read | Condition |
|---|---|
| Records and privacy policy | As `export_snapshot` for `[first day start, last day end)` |
| Allocations | `local_date` is one of the days (`ix_allocations_date`), any status, by date and id, with their slices and linked evidence uids |
| Change codes | Per allocation, `SliceReader::changes` over the Day review inputs of its `local_date`: the rows overlapping that day, their window contexts, the category rules and your evidence from the day's start to 10 minutes after its end (`EVIDENCE_WINDOW_AFTER`) (unreadable evidence gives `evidenceUnavailable`, as in the Day review) |
| Evidence kinds | For each linked uid: from your evidence markers, else `evidence_items.kind` (append-only); left out when unreadable (the exporter writes `unknown`) |
| Projects | Every project: id, name, archived (never the description); the exporter writes only those an exported entry uses |

Nothing is written, and on a read-only connection nothing can be. No schema change:
the schema stayed at version 9. Measured in a release build: 31 days of 5,000 rows and
10 approved entries each (155,000 rows) read in about 0.33 s.

## Inspecting the database

Read-only, while the app may be running. Do this in your own terminal, not from a Claude Desktop
session (ADR-0021):

```powershell
python -c "import sqlite3,sys; c=sqlite3.connect('file:'+sys.argv[1]+'?mode=ro', uri=True); print(c.execute('select id,status from tracking_sessions').fetchall())" "$env:APPDATA\com.worklogassistant.desktop\worklog.db"
```

Times can be converted with `datetime(started_at / 1000, 'unixepoch')` in SQL.
