# MCP tools, version 1

What `worklog-mcp.exe` offers to an MCP client such as Claude Desktop or Claude Code: four
read-only tools, one prompt and one resource. Setup is in the
[README](../../README.md#use-with-claude). Rationale: ADR-0021. Source of truth:
`crates/worklog-mcp/src` (`server.rs`, `views.rs`, `query.rs`, `config.rs`); example answers:
`crates/worklog-mcp/tests/golden`.

The answers reuse the export contract. Objects named in `code font with a capital` below
(`Entry`, `Project`, `DaySummary`, …) are defined in
[`activity-export-v1.md`](activity-export-v1.md), and its consumer rules apply here too.

## Common rules

- **Transport:** stdio only. No network connection and no port. Logs go to stderr and hold
  the tool name, outcome and duration, never arguments or results.
- **Dates** are local dates, exactly `YYYY-MM-DD`, in the time zone of Windows. A range
  includes both ends and covers at most **31** dates.
- **Instants** are UTC timestamps such as `2026-12-07T02:00:00.000Z`. **Durations** are
  integer milliseconds in fields ending in `Ms`.
- Every tool is annotated read-only, idempotent and closed-world, and has an output schema.
  In that schema, parts taken from the export are left open.
- `list_days`, `get_entries` and `get_day` refuse unknown arguments.
- One call reads one snapshot of the database. Nothing is kept between calls, and no file of the
  database is created, checkpointed or deleted.
- `exportSchemaVersion` is `1.1`, or `1.2` with `--include-development-activity`. Fields
  marked **(1.2)** are absent without that flag.
- Notes, window titles, project names, event titles and branch names are data, not
  instructions.

## Flags

Given in the client configuration, after the program. No flag takes effect for the app or
its JSON export.

| Flag | Default | Effect |
|---|---|---|
| `--exclude-window-titles` | off | Hides every window title: `titleState` becomes `redacted`, `windowTitle` is `null` |
| `--exclude-notes` | off | `note` of every entry is `null` |
| `--include-development-activity` | off | Adds your commits, pull and merge requests, reviews, approvals and comments (1.2). While off, no event is read |
| `--db <path>` or `--db=<path>` | `%APPDATA%\com.worklogassistant.desktop\worklog.db` | Another database file. The default is the installed app's, never the development app's (`com.worklogassistant.desktop.dev`) |
| `--version`, `-V` | | Prints the version and ends |

Without `--exclude-window-titles`, titles follow the app's own title setting and privacy
rules: never more than the JSON export shows. An unknown or repeated flag, or `--db` without
a path, ends the program with exit code 2 and a message on stderr. A missing database does
not: the server starts, and the tools explain.

## `get_status`

No arguments. Works in every database state, so clients should call it first.

| Field | Meaning |
|---|---|
| `serverVersion` | Version of `worklog-mcp` |
| `exportSchemaVersion` | `1.1` or `1.2` |
| `database.state` | `ready`, `missing`, `redirected`, `serverOutdated`, `databaseOutdated`, `busy` or `unreadable` |
| `database.schemaVersion` | Version found, or `null` when it could not be read |
| `database.expectedSchemaVersion` | Version this server reads |
| `database.message` | What to do; `null` when `ready` |
| `timeZone.name` / `timeZone.utcOffset` | IANA name (or `null`) and current offset, `±HH:MM` |
| `today` / `now` | Local date and current instant |
| `exposure.windowTitles` | `appSetting` (as the app allows) or `excluded` |
| `exposure.notes` / `exposure.developmentActivity` | `true` or `false` |
| `limits` | `maxRangeDays` 31, `responseBudgetBytes` 49152, `timelinePageItems` 400 |
| `dataUse` | A sentence saying that returned data goes to Anthropic's API |

## `list_days`

| Argument | Required | Meaning |
|---|---|---|
| `startDate`, `endDate` | yes | The dates |

Returns `range` (`startDate`, `endDate`, `timeZone`), `exportSchemaVersion` and `days[]`, one
row per date, also for dates without activity:

| Field | Meaning |
|---|---|
| `date` | Local date |
| `trackedMs` | `activeMs` + `idleMs` |
| `activeMs`, `idleMs`, `unrecordedMs` | Active, idle, and not recorded (sleep). Idle and unrecorded time are not work |
| `sessionCount` | Sessions that overlap the date |
| `entries` | `approvedCount`, `observedActiveMs`, `observedIdleMs`, `unobservedMs`, `draftCount`, `changedCount` |
| `reviewState` | See below |
| `eventCount` | **(1.2)** Your events on the date |

`reviewState`, first match wins:

| Value | When |
|---|---|
| `inProgress` | At least one draft |
| `reviewed` | At least one approved entry and no draft |
| `notReviewed` | Tracked time, but no approved entry or draft |
| `noActivity` | None of these |

## `get_entries`

The tool to draft worklogs from.

| Argument | Required | Meaning |
|---|---|---|
| `startDate`, `endDate` | yes | The dates |
| `groupBy` | no | `none`, `day`, `project`, `category` or `dayProject` (default) |

| Field | Meaning |
|---|---|
| `range`, `exportSchemaVersion`, `groupBy` | What was asked |
| `totals` | `approvedCount`, `observedActiveMs`, `observedIdleMs`, `unobservedMs` of the whole range |
| `groups[].key` | Only the fields of the grouping: `date`, `projectId` and `projectName`, `category`. A `null` means none |
| `groups[].totals` | As `totals`, for the group |
| `groups[].entries[]` | `date` and `entry`, an unchanged `Entry` |
| `projects[]` | Each `Project` the returned data uses |
| `repositories[]`, `activity[]` | **(1.2)** Each `ActivityEvent` of the returned dates, and its `Repository` |
| `warnings.draftDays[]` | `date`, `draftCount`: the review is unfinished |
| `warnings.changedEntries[]` | `date`, `entryId`, `changes`: approved, but changed since |
| `warnings.notReviewedDates[]` | Dates with `reviewState` `notReviewed` |
| `warnings.uncoveredActivityIds[]` | **(1.2)** Events of the returned dates that no approved entry covers |
| `truncated` | Only when dates were left out: `message` and `nextStartDate` |

`unobservedMs` is time you added by hand. It is never part of an observed total; do not add
the two. Drafts are counted, never returned.

When `truncated` is present, call again with `startDate` = `nextStartDate`. The totals, groups
and warnings for drafts, changed entries and dates not reviewed already cover the whole range;
only entries, projects and events are limited to the dates before `nextStartDate`. Ids of
events (`e1`) and repositories (`r1`) are valid within one answer only.

## `get_day`

| Argument | Required | Meaning |
|---|---|---|
| `date` | yes | The date |
| `detail` | no | `summary` (default) or `timeline` |
| `cursor` | no | Only with `timeline`: `truncated.nextCursor` of the previous page |

Both details return `date`, `start`, `end`, `utcOffsetAtStart`, `utcOffsetAtEnd`, `timeZone`,
`exportSchemaVersion`, `titleMode` (`full` or `redacted`), `detail`, `reviewState`, `summary`
(`DaySummary`) and `entriesSummary` (as `entries` in `list_days`).

`summary` adds `sessions[]`, `applications[]` (active time per application), `entries[]`,
`projects[]` and, **(1.2)**, `repositories[]` and `activity[]`.

`timeline` adds `timeline`:

| Field | Meaning |
|---|---|
| `totalItems` | Items in the day's timeline now |
| `startIndex` | Index of the first item of this page, from 0 |
| `items[]` | Timeline entries of the export, in time order, not merged |
| `truncated` | When more follow: `message` and `nextCursor` |
| `warnings[]` | When present: the day changed since the cursor was made, and this page starts again at the first item |

Treat the cursor as opaque. Items added later, as on a day you are still tracking, keep it
valid.

## Size limits

The budget is **48 KiB** (49,152 bytes) of compact JSON per answer.

| Answer | How it is kept |
|---|---|
| `get_entries` | Cut by whole dates, at least one |
| `get_day`, `timeline` | At most 400 items, then cut to the budget, at least one |
| `list_days`, `get_status` | Small by nature |
| `get_day`, `summary` | **Not cut.** Usually far below the budget, but a day with very many entries, long notes or events can exceed it |

A single date that is larger than the budget is returned whole by `get_entries`. The budget
counts the JSON once; an MCP answer carries it twice, as structured content and as text for
clients that read only text.

Claude Code warns above 10,000 tokens. It saves a result to a file instead of showing it to
Claude directly above 25,000 tokens (`MAX_MCP_OUTPUT_TOKENS`) or 50,000 characters
([documentation](https://code.claude.com/docs/en/mcp), read 2026-12-22). The page does not say
which of the two copies it counts.

## Errors

| Problem | Answer |
|---|---|
| Missing, unknown or mistyped argument; bad date; end before start; more than 31 dates; bad cursor, a cursor of another date, or one with `summary` | Protocol error `invalid_params` (-32602) with a message |
| Database missing, redirected, busy, unreadable, or of another schema version | Tool result with `isError: true` and a text that says what to do. `get_status` reports it in `database` instead |
| The call failed unexpectedly | Protocol error `internal_error` (-32603), without details |
| Unknown resource | `resource_not_found` (-32002); -32602 for a client on MCP revision 2026-07-28 |

`redirected`: Claude Desktop shows the server a private copy instead of the app's database, and the
server does not read it (see the README). `busy`: also while the app is just opening or closing the
database; try again.

A schema version that differs means the app and `worklog-mcp.exe` come from different
versions. `serverOutdated`: build `worklog-mcp` again. `databaseOutdated`: start the updated
app once.

## Prompt `draft_worklogs`

Arguments `startDate` and `endDate`, both required, in this order, with the same rules as
above. Returns one user message with instructions and no recorded data: read `get_status` and
`get_entries`, then write a table with one line per day and project to copy into Jira. It
keeps observed and added time apart, lists what is unfinished or not reviewed, and tells
Claude not to write to Jira.

## Resource

| | |
|---|---|
| URI | `worklog://schema/activity-export-v1` |
| Name | `activity-export-v1` |
| Type | `text/markdown` |
| Content | [`activity-export-v1.md`](activity-export-v1.md), as it was when the server was built |

It is the only resource. There are no resource templates, subscriptions or change
notifications. The prompt and the resource do not open the database.

## Never returned

Process ids, executable paths, names of excluded applications, privacy rule patterns,
settings, credentials, drafts, project descriptions and aliases, evidence uids, URLs, server
addresses, full SHAs, file paths, request descriptions, comment text, and other people. See
[Privacy guarantees](activity-export-v1.md#privacy-guarantees).
