# Activity export, schema 1.x

Worklog Assistant writes one JSON document per export. This page is the contract for
consumers (for example a future MCP server). Examples:
[`activity-export-v1.example.json`](activity-export-v1.example.json) (1.0) and
[`activity-export-v1.1.example.json`](activity-export-v1.1.example.json) (the same day
with approved entries, 1.1). Rationale: ADR-0007, and ADR-0019 for 1.1. Source of truth:
`crates/worklog-exporter/src/v1.rs`.

## Versions

| Version | Written when | Adds |
|---|---|---|
| `1.0` | Entries are not included | — |
| `1.1` | Entries are included (even when none are approved) | `projects[]`, `summary.entries`, `days[].entries` ([Approved entries](#approved-entries-11)) |

1.1 only adds optional fields; nothing in 1.0 is removed, renamed, retyped or given a
new meaning. **1.0 stays producible**: an export without entries is byte-for-byte the
1.0 format, and every 1.1 file is also read correctly by a 1.0 reader that follows the
rules below. A 1.1 file whose entry lists are empty means "no approved entries", not
"not exported".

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
| `schemaVersion` | string | `"MAJOR.MINOR"`: `1.0`, or `1.1` with entries |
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
| `projects[]` | Project | (1.1) Projects an exported entry uses, by id |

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
| `entries` | (1.1, range only) EntriesSummary: the sums of the days' |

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
| `entries` | (1.1) DayEntries: your approved entries of this date |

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

## Approved entries (1.1)

Entries are your decisions in the Day review (ADR-0018): what observed time was for, and
time you added that was not observed. Only **approved** entries are exported; drafts are
only counted and rejected entries are left out. Example in
[`activity-export-v1.1.example.json`](activity-export-v1.1.example.json).

### Project

| Field | Meaning |
|---|---|
| `id` | Project id, stable within one database |
| `name` | Project name |
| `archived` | Whether the project is archived |

Only projects referenced by an exported entry are listed. Descriptions, aliases and
repositories are never exported.

### EntriesSummary (`summary.entries`, `days[].entries.summary`)

| Field | Meaning |
|---|---|
| `approvedCount` | Approved entries exported |
| `observedActiveMs` | Activity time in approved entries |
| `observedIdleMs` | Idle time in approved entries |
| `unobservedMs` | Time you added that was **not observed**; never part of `trackedMs`, `activeMs` or any other observed total |
| `draftCount` | Entries still in draft (not exported): the review is not finished |
| `changedCount` | Approved entries with at least one change since you decided |

The range values are the sums of the days.

### DayEntries (`days[].entries`)

| Field | Meaning |
|---|---|
| `summary` | EntriesSummary of this date |
| `approved[]` | Entry: approved entries whose local date is this date, in start order |

An entry belongs to the local date it was decided under. Its ranges are exact UTC
instants; if the time zone changed since, they may lie outside the day's `start`/`end`.
Entries are never clipped, merged or split across days.

### Entry

| Field | Meaning |
|---|---|
| `id` | Entry id, stable within one database; never reused |
| `kind` | `observed` (activity and idle ranges) or `unobserved` (time you added) |
| `origin` | `suggestion`, `suggestion_edited`, `manual`, `unobserved_manual` |
| `projectId` | A `projects[].id`, or `null` for an entry with a category only |
| `category` | `development`, `meeting_discussion`, `research_documentation`, `review_testing`, `planning_coordination`, `other_work`, `unclassified` ("reviewed, purpose not recorded"), or `null` |
| `note` | Your note as written (at most 2000 characters), or `null` |
| `approvedAt` | Instant you approved it |
| `observedActiveMs` / `observedIdleMs` / `unobservedMs` | Exactly the sums of the matching `ranges`; `unobservedMs > 0` exactly when `kind` is `unobserved` |
| `ranges[]` | `type` (`activity`, `idle`, `unobserved`), `sessionId` (`null` for unobserved time and for a row no longer stored), `start`, `end`, `durationMs`; adjacent ranges of one type and session are joined |
| `evidence` | Number of your linked events per kind (`commit`, `pull_request`, `review`, …; `unknown` when a kind can no longer be read). Only kinds present; `{}` when none |
| `changes[]` | What changed since you decided, as the Day review reports it at export time: `sliceMissing`, `sliceOutsideRow`, `projectChanged`, `categoryChanged`, `evidenceMissing`, `evidenceNotSeenUpstream`, `evidenceUnavailable`. Each code at most once; `[]` when nothing changed |

`kind`, `origin`, `category`, range `type` and change codes are open enums.

### Consumer rules for entries

1. Entries are decisions **you approved**. They are the only part of the file that says
   what time was *for*; activities and the timeline say only what was observed.
2. Never add `unobservedMs` to `trackedMs` or `activeMs`, and never present it as
   observed. Report it separately ("added, not observed").
3. Treat an entry with non-empty `changes` as approved but worth a second look; do not
   silently drop or alter it.
4. `draftCount > 0` means the day's review is unfinished; say so rather than treating the
   approved entries as the whole day.
5. Unknown `kind`, `origin`, `category`, range `type` and change codes are opaque: keep
   the entry, ignore the unknown value.

## Privacy guarantees

- No process ids and no executable paths.
- Excluded activities keep only their time.
- Window titles only where the user's privacy settings allow them at export time.
- No privacy rule patterns, settings, credentials or tokens.
- (1.1) Entries carry only ids, codes, times, your project names and your notes: no
  window title, process name, path, project description, alias, repository, evidence
  uid, commit SHA or URL, and no before/after values of changes. Notes are free text you
  wrote and are exported as written.
