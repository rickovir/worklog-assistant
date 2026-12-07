# Activity export, schema 1.x

Worklog Assistant writes one JSON document per export. This page is the contract for
consumers (for example a future MCP server). Example:
[`activity-export-v1.example.json`](activity-export-v1.example.json). Rationale:
ADR-0007. Source of truth: `crates/worklog-exporter/src/v1.rs`.

## Reading rules for consumers

1. Check `schema == "worklog-assistant/activity-export"`.
2. Check that `schemaVersion` starts with `1.`; refuse other major versions.
3. Ignore fields you do not know.
4. Skip `days[].timeline[]` entries whose `type` you do not know. Treat unknown idle
   `reason` and app `kind` values as opaque.
5. Do not infer work from data that is not there: `unrecorded` means nothing was
   recorded, `idle` means the user was away or the screen was locked, and an `excluded`
   app means the user chose to hide it.

## Formats

| Kind | Format | Example |
|---|---|---|
| Instant | RFC 3339, UTC, 3 fractional digits, `Z` | `2026-12-07T02:00:00.000Z` |
| Local date | `YYYY-MM-DD` | `2026-12-07` |
| UTC offset | `±HH:MM` | `+07:00` |
| Duration | integer milliseconds, field name ends in `Ms` | `1500000` |

The file is UTF-8 without a byte-order mark, pretty-printed, ending with a newline.

## Document

| Field | Type | Meaning |
|---|---|---|
| `schema` | string | Always `worklog-assistant/activity-export` |
| `schemaVersion` | string | `"MAJOR.MINOR"`, currently `1.0` |
| `generatedAt` | instant | When the export was built |
| `generator.name` / `.version` | string | Writing application and its version |
| `range.startDate` / `.endDate` | date | First and last local date, inclusive (at most 31 dates) |
| `range.start` / `.end` | instant | UTC window covered (end exclusive) |
| `range.timeZone.name` | string or null | IANA name of the OS time zone, when known |
| `range.timeZone.source` | string | `os` |
| `privacy.appliedAt` | instant | When privacy settings were applied |
| `privacy.titleMode` | `full` \| `redacted` | Global window-title setting |
| `privacy.enabledRules.exclude` / `.redactTitle` | integer | Number of enabled rules (patterns are never exported) |
| `summary` | RangeSummary | Totals for the range |
| `sessions[]` | Session | Sessions overlapping the range, unclipped, in start order |
| `days[]` | Day | One per local date, including dates without activity |

### RangeSummary and DaySummary

| Field | Meaning |
|---|---|
| `dayCount` | (range only) number of dates |
| `trackedMs` | `activeMs + idleMs` |
| `activeMs` | Time in activities, including excluded ones |
| `idleMs` | `inactivityMs + lockedMs` |
| `inactivityMs` | Idle without keyboard or mouse input (after 5 minutes; counted from the last input) |
| `lockedMs` | Idle with the workstation locked |
| `unrecordedMs` | Time inside sessions with no record (sleep, hibernate); never part of `trackedMs` |
| `sessionCount` | Sessions overlapping the period (range: distinct sessions) |
| `interruptedSessionCount` | Of those, sessions that ended without Stop |

### Session

| Field | Meaning |
|---|---|
| `id` | Session id, stable within one database |
| `status` | `active` (running when exported), `stopped`, `interrupted` (app closed or crashed; never resumed) |
| `startedAt` | When the user started tracking |
| `endedAt` | End, or `null` while running |
| `recordedUntil` | Last persisted checkpoint; no data exists after it. A running session is exported only up to here (at most ~30 s old). |

### Day

| Field | Meaning |
|---|---|
| `date` | Local date |
| `start` / `end` | UTC window of the date (23 or 25 hours on daylight-saving days) |
| `utcOffsetAtStart` / `utcOffsetAtEnd` | Offsets in effect at the first and last instant |
| `summary` | DaySummary |
| `sessions[]` | `sessionId`, clipped `start`/`end`, `startsBeforeDay`, `endsAfterDay`, `activeMs`, `idleMs` |
| `applications[]` | `kind`, `key`, `processName`, `activeMs`, `activityCount`; most used first |
| `timeline[]` | Entries in time order, clipped to the day |

### Timeline entries

All entries have `type`, `sessionId`, `start`, `end`, `durationMs`.

| `type` | Extra fields | Meaning |
|---|---|---|
| `activity` | `app` | One recorded stretch with the same application and title. Not merged. |
| `idle` | `reason`: `inactivity` \| `locked` | User away or screen locked |
| `unrecorded` | — | Nothing recorded (sleep, hibernate) |

`app`:

| Field | Meaning |
|---|---|
| `kind` | `application`, `excluded` (hidden by a rule; no identity), `unknown` (process not identifiable) |
| `processName` | Executable file name, e.g. `Code.exe`; `null` for `excluded` and `unknown` |
| `titleState` | `full`, `redacted`, `excluded`, `unavailable` |
| `windowTitle` | Only when `titleState` is `full`; otherwise `null` |

## Privacy guarantees

- No process ids and no executable paths.
- Excluded activities keep only their time.
- Window titles only where the user's privacy settings allow them at export time.
- No privacy rule patterns, settings, credentials or tokens.
