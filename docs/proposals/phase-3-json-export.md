# Worklog Assistant – Phase 3 (JSON Export) proposal

- Status: Approved (decisions A–F as proposed); implemented. Contract: ADR-0007 and
  `docs/schema/activity-export-v1.md`. The storage snapshot type is named `RecordSnapshot`.
- Date: 2026-12-07
- Scope: export recorded activity for one local date or a date range to a versioned JSON
  file chosen with the native Save dialog. No MCP, Jira or AI features. The tracking engine,
  schema and Phase 2 semantics stay as they are.

## 1. What exists today (and gets reused)

| Piece | Where | Reuse in Phase 3 |
|---|---|---|
| Domain types: `TrackingSession`, `Activity`, `IdlePeriod`, `TitleState`, `IdleReason` | `worklog-core/model.rs` | Input to the exporter |
| Privacy: `PrivacyPolicy::filter_stored` (only removes data; exclude ⇒ no pid/name/path/title) | `worklog-core/privacy.rs` | Already applied by storage on read, so the exporter never sees raw identities |
| Day windows: `local_day_bounds` (DST-aware), clipping, totals, gaps: `build_daily_dashboard` | `worklog-core/reporting.rs` | Called once per day of the range, so the numbers are identical to the dashboard |
| One-snapshot read of a UTC window: `SqliteStore::day_records` | `worklog-storage/reporting.rs` | Generalised to a range, plus the privacy policy in the same transaction |
| Read-only connections (`OpenMode::ReadOnly` ⇒ `query_only`) | `worklog-storage` | The export command cannot write to the database |
| Tauri commands with typed `CommandError`, blocking work on a worker | `apps/desktop/src-tauri` | New `export_json` command |

Nothing in Phase 1 or 2 has to change behaviour. The only refactor is sharing the SQL
between `day_records` and the new range read.

## 2. JSON schema (version 1.0)

### Example

One day with one session. Times are UTC. The machine is at UTC+07:00. The window title is
invented for the example.

```json
{
  "schema": "worklog-assistant/activity-export",
  "schemaVersion": "1.0",
  "generatedAt": "2026-12-07T12:05:31.204Z",
  "generator": { "name": "Worklog Assistant", "version": "0.1.0" },
  "range": {
    "startDate": "2026-12-07",
    "endDate": "2026-12-07",
    "start": "2026-12-06T17:00:00.000Z",
    "end": "2026-12-07T17:00:00.000Z",
    "timeZone": { "name": "Asia/Bangkok", "source": "os" }
  },
  "privacy": {
    "appliedAt": "2026-12-07T12:05:31.204Z",
    "titleMode": "full",
    "enabledRules": { "exclude": 1, "redactTitle": 1 }
  },
  "summary": {
    "dayCount": 1,
    "trackedMs": 3300000,
    "activeMs": 2640000,
    "idleMs": 660000,
    "inactivityMs": 360000,
    "lockedMs": 300000,
    "unrecordedMs": 300000,
    "sessionCount": 1,
    "interruptedSessionCount": 0
  },
  "sessions": [
    {
      "id": 7,
      "status": "stopped",
      "startedAt": "2026-12-07T02:00:00.000Z",
      "endedAt": "2026-12-07T03:00:00.000Z",
      "recordedUntil": "2026-12-07T03:00:00.000Z"
    }
  ],
  "days": [
    {
      "date": "2026-12-07",
      "start": "2026-12-06T17:00:00.000Z",
      "end": "2026-12-07T17:00:00.000Z",
      "utcOffsetAtStart": "+07:00",
      "utcOffsetAtEnd": "+07:00",
      "summary": {
        "trackedMs": 3300000,
        "activeMs": 2640000,
        "idleMs": 660000,
        "inactivityMs": 360000,
        "lockedMs": 300000,
        "unrecordedMs": 300000,
        "sessionCount": 1,
        "interruptedSessionCount": 0
      },
      "sessions": [
        {
          "sessionId": 7,
          "start": "2026-12-07T02:00:00.000Z",
          "end": "2026-12-07T03:00:00.000Z",
          "startsBeforeDay": false,
          "endsAfterDay": false,
          "activeMs": 2640000,
          "idleMs": 660000
        }
      ],
      "applications": [
        { "kind": "application", "key": "code.exe", "processName": "Code.exe", "activeMs": 1500000, "activityCount": 1 },
        { "kind": "application", "key": "chrome.exe", "processName": "chrome.exe", "activeMs": 780000, "activityCount": 2 },
        { "kind": "excluded", "key": "excluded", "processName": null, "activeMs": 360000, "activityCount": 1 }
      ],
      "timeline": [
        {
          "type": "activity", "sessionId": 7,
          "start": "2026-12-07T02:00:00.000Z", "end": "2026-12-07T02:25:00.000Z", "durationMs": 1500000,
          "app": { "kind": "application", "processName": "Code.exe", "titleState": "full",
                   "windowTitle": "reporting.rs - worklog-assistant - Visual Studio Code" }
        },
        {
          "type": "activity", "sessionId": 7,
          "start": "2026-12-07T02:25:00.000Z", "end": "2026-12-07T02:31:00.000Z", "durationMs": 360000,
          "app": { "kind": "excluded", "processName": null, "titleState": "excluded", "windowTitle": null }
        },
        {
          "type": "idle", "sessionId": 7, "reason": "locked",
          "start": "2026-12-07T02:31:00.000Z", "end": "2026-12-07T02:36:00.000Z", "durationMs": 300000
        },
        {
          "type": "activity", "sessionId": 7,
          "start": "2026-12-07T02:36:00.000Z", "end": "2026-12-07T02:44:00.000Z", "durationMs": 480000,
          "app": { "kind": "application", "processName": "chrome.exe", "titleState": "redacted", "windowTitle": null }
        },
        {
          "type": "idle", "sessionId": 7, "reason": "inactivity",
          "start": "2026-12-07T02:44:00.000Z", "end": "2026-12-07T02:50:00.000Z", "durationMs": 360000
        },
        {
          "type": "unrecorded", "sessionId": 7,
          "start": "2026-12-07T02:50:00.000Z", "end": "2026-12-07T02:55:00.000Z", "durationMs": 300000
        },
        {
          "type": "activity", "sessionId": 7,
          "start": "2026-12-07T02:55:00.000Z", "end": "2026-12-07T03:00:00.000Z", "durationMs": 300000,
          "app": { "kind": "application", "processName": "chrome.exe", "titleState": "redacted", "windowTitle": null }
        }
      ]
    }
  ]
}
```

(The real file is pretty-printed with one field per line; it is compacted here.)

### Field reference

| Field | Meaning |
|---|---|
| `schema` | Constant identifier of the document type. Consumers check it before anything else. |
| `schemaVersion` | `"MAJOR.MINOR"` (see §3). |
| `generatedAt` | When the export was built (UTC). |
| `generator` | App name and version. Informational only. |
| `range` | Requested local dates (inclusive), the UTC window they cover, and the OS time zone. |
| `privacy` | Which privacy settings were applied: the title mode and **how many** enabled rules of each kind. Rule patterns are never exported, because a pattern such as `title_contains: "Client X"` would reveal what it hides. |
| `summary` | Totals for the whole range. `sessionCount` counts **distinct** sessions, so a session crossing midnight is counted once (the per-day counts would count it twice). |
| `sessions[]` | Every session overlapping the range, **unclipped**, in start order. |
| `days[]` | One entry per local date in the range, **including days with no activity** (all zeros, empty lists), so "nothing was recorded" is explicit. |
| `days[].sessions[]` | The part of each session inside that day (clipped), with flags when it continues across midnight. |
| `days[].applications[]` | Active time per application for the day, most used first. Same grouping as the dashboard. |
| `days[].timeline[]` | Every recorded segment of the day in time order, clipped to the day. `type` is `activity`, `idle` or `unrecorded`. |

## 3. Design explanations

### Schema versioning

- `schemaVersion` is `"MAJOR.MINOR"`, starting at `"1.0"`.
- **Minor** (1.0 → 1.1): only additions. New optional fields, or new values in the enums
  that are documented as open: timeline `type`, idle `reason` and application `kind`.
  Existing fields are never removed, renamed, retyped, or given a new meaning.
- **Major** (1.x → 2.0): anything else.
- Consumer rules, documented with the schema: ignore unknown fields; skip timeline entries
  with an unknown `type`; refuse a different major version.
- The JSON types live in their own versioned module (`worklog_exporter::v1`) and are
  separate from the domain types. A refactor of `worklog-core` therefore cannot change the
  file format by accident. A golden-file test compares a fixed export with a committed
  example file, so any format change fails the build until the example (and the version)
  is updated on purpose.

### Timestamps, dates and time zones

- **Instants:** RFC 3339 in UTC with exactly three fractional digits and `Z`
  (`2026-12-07T02:00:00.000Z`). The format is fixed for every timestamp, so consumers can
  parse with a single pattern and sort strings correctly.
- **Durations:** integer milliseconds in fields ending in `Ms`. No floats anywhere in the
  file (the dashboard's `share` is left out; it can be derived).
- **Local dates:** `YYYY-MM-DD` in `range.startDate`, `range.endDate` and `days[].date`.
- **Day boundaries:** each day carries its own UTC `start` and `end` and the UTC offset at
  both ends. A daylight-saving day is visibly 23 or 25 hours long, and nothing has to be
  recomputed by the consumer. The rules are the same as in the dashboard (ADR-0006).
- **Time zone:** `range.timeZone.name` is the OS time zone as an IANA name (for example
  `Europe/Berlin`), or `null` if it cannot be determined. The per-day offsets are always
  present, so the file is correct even without the name.

### Sessions

- `status` is `active`, `stopped` or `interrupted`, exactly as stored.
- `endedAt` is `null` for an active session.
- `recordedUntil` is the last persisted heartbeat. For an interrupted session it equals
  `endedAt`. For a session that is still running it shows where the recorded data stops.
- The export contains **stored data only**. The dashboard's live tail (extending the open
  segment to "now") is display-only and is **not** applied. A session that is running
  during the export therefore ends at its last checkpoint, which is up to 30 s old
  (decision C).

### Activities, idle periods and unrecorded time

- `activity`: one stored activity row, clipped to the day. Rows are **not merged**. Each row
  is one stretch with the same application and title, as recorded.
- `idle`: one stored idle period. `reason` is `inactivity` (no input) or `locked`.
- `unrecorded`: time inside a session where nothing was recorded (sleep, hibernate). It is
  the dashboard's "gap" under a clearer name for consumers, with the same rule (more than
  the tracker's gap threshold, `max(3 × poll, 10 s)`, between segments or at session edges).
- These three never overlap, and inside a session they cover the session's time in that
  day apart from sub-threshold scheduler jitter.
- No descriptions are generated or inferred. Applications and titles appear exactly as
  recorded and privacy-filtered.

### Privacy behaviour

- All activity data comes from `SqliteStore`, which re-applies the **current** privacy
  policy on read (`filter_stored`). The exporter never reads raw rows and never queries
  the database itself.
- `windowTitle` is non-null only when `titleState` is `full`. With the global
  "Record window titles" setting off, or a matching redact rule, it is `null` with
  `titleState: "redacted"`.
- Excluded activities keep only their time span:
  `{ kind: "excluded", processName: null, titleState: "excluded", windowTitle: null }`. They
  are aggregated under one anonymous `excluded` application.
- **PID is never exported** (decision A). It is meaningless outside the machine and a
  live process identifier.
- **The executable path is not exported in v1** (decision B). It often contains the
  Windows user name (`C:\Users\<name>\AppData\…`) and adds nothing an AI needs beyond the
  process name. Adding it later is a compatible minor change. Removing it later would not
  be.
- No settings, rule patterns, file paths, credentials or tokens are exported.
- Window titles that the user allows can still contain sensitive text (e-mail subjects,
  customer names). The export panel states the current title setting before export, and
  the privacy settings stay the single place to control it.

### Summary calculation

- **Per day:** exactly the dashboard's `DailySummary`, from the same
  `build_daily_dashboard`, but without the live tail. Sessions crossing midnight are
  split, and unrecorded time is never counted as tracked.
- **Range:** the sum of the days for every duration, plus counts of **distinct** sessions
  and distinct interrupted sessions.

### Evolving without breaking MCP consumers

- Additive changes only within a major version (§3, versioning).
- The `schema` and `schemaVersion` fields let the future MCP server reject files it does
  not understand instead of misreading them.
- The JSON types are separate from domain types, protected by the golden-file test.
- A human-readable schema document is committed next to the example
  (`docs/schema/activity-export-v1.md` and `activity-export-v1.example.json`).
- The future MCP server can call the same `worklog_exporter::build_export` function
  instead of parsing files, so there is one implementation of the contract.

## 4. Crate and module structure

```
crates/worklog-exporter/          NEW (no SQLite, no Tauri, no Win32)
  src/lib.rs                      public API: ExportRequest, build_export, write_export, ExportError
  src/v1.rs                       serde types of the 1.0 contract (separate from domain types)
  src/build.rs                    date range → day windows → build_daily_dashboard per day → v1 types
  src/timestamp.rs                fixed RFC 3339 millisecond UTC serializer
  src/write.rs                    pretty JSON, UTF-8, atomic write (temp file in same folder + rename)
  tests/golden.rs                 fixed input → compares with docs/schema/activity-export-v1.example.json

crates/worklog-storage/src/reporting.rs
  + SqliteStore::export_snapshot(start, end) -> ExportSnapshot { records: DayRecords, policy: PrivacyPolicy }
    (one read transaction; shares the SQL of day_records, which keeps its behaviour)

apps/desktop/src-tauri/src/commands.rs
  + export_json(startDate, endDate) -> ExportResult | null
    validates dates → native Save dialog (Rust side) → read-only snapshot → build → write

apps/desktop/src/
  api.ts                          + exportJson()
  components/ExportPanel.tsx      day / range choice, title-setting note, result message
```

- `build_export` is generic over the time zone (`chrono::TimeZone`), so tests can use
  fixed offsets and `chrono-tz` DST zones. The desktop passes `chrono::Local` and the IANA
  name.
- The range is cut into days with `local_day_bounds`. Each day gets only the rows that
  overlap it before `build_daily_dashboard` is called, so the cost stays linear in the
  number of rows.
- `worklog-core` gains nothing new except, if needed, small helpers. The JSON contract
  does not live there.

## 5. Dependencies

| Dependency | Where | Why | Notes |
|---|---|---|---|
| `tauri-plugin-dialog` 2.8 | desktop (Rust only) | Native Windows Save File dialog | Called from Rust (`blocking_save_file`), so **no npm package and no capability permission** is needed. The webview never supplies a file path. |
| `iana-time-zone` 0.1 | desktop | OS time zone as an IANA name | Already in the dependency tree through `chrono`'s `clock` feature; this only makes it direct. |
| `serde_json`, `chrono`, `serde`, `thiserror` | exporter | Existing workspace dependencies | — |
| `tempfile` (dev) | exporter tests | Already a workspace dev-dependency | — |

No new frontend dependencies.

## 6. Export UI and user flow

1. An **Export JSON…** button sits next to the date navigator.
2. It opens a small inline panel:
   - **This day:** the date currently shown on the dashboard (default).
   - **Date range:** two date inputs. Neither can be after today, the end must not be
     before the start, and at most 31 days are allowed (decision D).
   - A note with the current privacy state, for example "Window titles: included where
     your privacy settings allow (1 exclude rule, 1 redact rule)."
3. **Export…** calls `export_json`. Rust shows the native Save dialog with a suggested
   name (`worklog-2026-12-07.json` or `worklog-2026-12-01_to_2026-12-07.json`) and a JSON
   filter. Windows asks before overwriting an existing file.
4. Outcomes:
   - **Saved:** a message with the file path, the number of days and the number of
     activities.
   - **Cancelled:** nothing happens and no message is shown.
   - **Error:** the usual error banner, for example "Could not write the file: access
     denied".
5. The panel can be used while tracking is running. The export notes that a running
   session is included up to its last checkpoint.

## 7. Incremental plan

Each step ends with `cargo fmt`, `check`, `clippy`, the workspace tests, and `npm run
build` where it applies, plus a report of changed files.

| # | Step | Tests |
|---|---|---|
| 1 | `worklog-exporter` crate: v1 types, timestamp format, `build_export`, ADR-0007 (export contract) | Unit tests: single day, empty range (all days present with zeros), session crossing midnight (split per day, counted once in the range), DST day (23 h / 25 h windows and offsets), excluded activity serializes with no identity (asserted on the JSON text), redacted title, unrecorded gap, running session ends at heartbeat, exact timestamp format |
| 2 | Atomic `write_export` and the golden example + schema document | Write and read back with `tempfile`; no partial file on error; golden-file comparison |
| 3 | Storage `export_snapshot` (shared SQL with `day_records`) | Multi-day window, privacy re-applied on read, policy returned from the same snapshot, `day_records` unchanged |
| 4 | Desktop `export_json`: date validation, Save dialog from Rust, read-only store, IANA zone, result type | Date validation (order, 31-day limit, format), file-name suggestion, error kinds |
| 5 | Export panel in the UI | `npm run build`; manual run |
| 6 | Verification on the real database: export today and a range, check totals against the dashboard, check that no excluded process name, PID or executable path appears in the file, and that the database is unchanged (row counts and `PRAGMA data_version` before/after) | Full report |

## 8. Risks and compatibility concerns

| Risk | Mitigation |
|---|---|
| Accidental contract changes | Separate v1 types, golden-file test, documented consumer rules |
| Privacy leak through a new field | Excluded records are built from already-filtered data. A test serializes an export containing excluded rows and asserts that their original name, path and PID do not appear anywhere in the text. PID and path are not part of v1 at all. |
| Rules added later change older exports | Intended and consistent with the dashboard: the current policy is applied on read. `privacy.appliedAt` records when. |
| Allowed titles still contain sensitive text | User-controlled through existing privacy settings; the panel shows the current state before export |
| Large ranges | 31-day limit; about 1,600 activity rows per heavy day, so a 31-day file is roughly 10–15 MB. Built in memory on a worker thread. |
| Running session during export | Stored data only, up to the last checkpoint; `recordedUntil` makes this explicit |
| Time zone name unavailable or OS zone changed | `name` may be `null`; per-day UTC offsets are always present; day windows are computed once per export |
| Daylight-saving days | Same tested `local_day_bounds` as the dashboard; offsets at both ends of each day |
| Overwriting or partial files | Native dialog confirms overwrite; atomic write via temp file and rename in the same folder |
| Export touching tracking data | Read-only connection (`query_only`); verified with before/after checks on the real database |
| `tauri-plugin-dialog` version drift | Pinned to the 2.x line matching `tauri` 2.13 (crates.io's latest is a 3.0 alpha) |

## 9. Decisions needed

Defaults apply unless changed:

| | Decision | Default |
|---|---|---|
| A | PID in the export | **Never** |
| B | Executable path in v1 | **Left out** (contains the Windows user name; can be added later as a compatible minor change) |
| C | Running session | Stored data only, up to the last checkpoint; no live tail |
| D | Maximum range | 31 days |
| E | Days without activity inside the range | Included with zeros and empty lists |
| F | Save dialog | Rust side through `tauri-plugin-dialog`; no frontend dialog permission |
