# ADR-0020: Your development activity in the JSON export (schema 1.2)

- Status: Accepted (Stages 12.1–12.5 implemented)
- Date: 2026-12-17
- Builds on: ADR-0007 (JSON export contract), ADR-0008 (evidence model and privacy
  classes), ADR-0019 (approved entries, schema 1.1)
- Proposal: `docs/proposals/phase-4-stage-12-evidence-in-export.md` (decisions A–G as
  proposed)

## Context

A 1.1 export says how much evidence backs an approved entry (`"evidence": {"commit": 3}`)
but not which commits or merge requests, and it says nothing about events that no
approved entry covers. Reading the file, an AI that writes ticket worklogs cannot tell
what the time was spent on, so its descriptions do not match the day. The connectors
already store the needed facts (ADR-0008): titles, branches, numbers, SHAs.

## Decisions

### Version and switch

- Your development activity is added as schema **1.2**, a minor version: every new field
  is optional; nothing in 1.0 or 1.1 is removed, renamed, retyped or given a new meaning.
- It is behind **"Include development activity (titles, branches, numbers)"** in the
  Export dialog, nested under "Include approved entries": **off by default** and
  remembered for the next export in the frontend's `localStorage`, never in the database
  (decision F). Activity is only written together with entries, because events link to
  them.
- **1.0 and 1.1 stay producible and unchanged.** With the switch off the file is the 1.1
  (or 1.0) file, byte for byte, and no event is read. The 1.0 and 1.1 golden files are
  frozen; `activity-export-v1.2.example.json` protects 1.2.
- `privacy.developmentActivity: "details"` records in the file that it holds activity.

### Which events

- **Only yours** (`Actor::Me`), with the same rule as the Day review. Other people's
  commits, reviews and comments are never exported.
- **All your events on the exported dates** (decision A), not only those linked to an
  approved entry. Each carries `entryIds`, so "covered by an approved entry" differs from
  "you did this, no entry covers it" (`[]`). An event belongs to the local date its
  `occurredAt` falls in.
- An event is the item's **current revision**, once: a pull or merge request appears on
  the day it was opened (`occurredAt` is its creation), with its state at export time.
  Events are read by `occurredAt`, so a request opened earlier and merged on an exported
  day is not an event of that day; the commits, reviews and comments made on it that day
  are.
- **Never from an excluded repository or clone.** Exclusion already purges their
  evidence; the read checks the flags again so a row left behind cannot leak. A commit
  seen only in excluded places is dropped; one also seen elsewhere keeps the other
  repository.

### Which fields

| Exported | Never exported |
|---|---|
| kind code, action, `occurredAt`, project | URLs (they contain the GitLab host; decision C) |
| pull/merge request number, title, state, source and target branch | bodies: descriptions, commit bodies, review and comment text (decision E) |
| commit subject, 7-character SHA (decision B), lines added/removed | full SHAs, stored uids, GitLab discussion and note ids |
| repository provider and path (`group/project`) | the instance host, folders on your computer, changed file paths |
| ticket keys found in titles, subjects and branches (decision D) | anyone else: authors, reviewers, requested reviewers, committers, your own name and email |

- A review, approval, comment or review request names **the pull or merge request it
  belongs to** (number, title, state, branches), also when someone else opened it: an
  approval of "#143 Update CI cache" is your work, and the AI cannot describe it from
  "approved" alone. The request's author is never written. The storage read returns
  those requests (`DevelopmentActivity::change_requests`); when one is not stored the
  fields are `null`.
- Actions: `committed`, `opened`, `reviewed` (commented, changes requested, dismissed),
  `approved` (an approving GitHub review or a GitLab approval), `unapproved`,
  `commented`, `review_requested`, `review_request_removed`. An open enum.
- Repositories and events get **file-local ids** (`r1`, `e1`): stable within the file
  only, so no stored identity leaves the app. A clone without remotes is listed with
  `path: null`.
- **Ticket keys** match `[A-Z][A-Z0-9]+-\d+` not glued to a letter or digit on either
  side (`feature/PROJ-1-x`, `PROJ-1_x`, `[WL-7]` match; `proj-1`, `xPROJ-1`, `PROJ-1a` do
  not). `UTF-`, `SHA-`, `ISO-` and `CVE-` lookalikes are never keys. Per event from the
  title (or subject) and source branch; per entry, the keys of its linked events. Nothing
  checks that a ticket exists.
- `projects[]` also lists the projects of events and repositories; `evidence` counts are
  exactly as in 1.1, and an entry's `activityIds` lists only events that are in the file.

### No durations from events

An event says **what** you did and when, never how long: no event field is a duration,
and time comes only from entries and the timeline. The schema document makes this a
consumer rule.

### Ownership

- `worklog-storage`: `SqliteStore::entries_snapshot_with_activity(days)` reads, in the
  export's read transaction, the events, the repositories they use (provider, linked
  project) and the referenced requests (`DevelopmentActivity`). `entries_snapshot` is
  unchanged and reads no events. A failure to read events fails the 1.2 export instead of
  writing a file that silently lacks them.
- `worklog-exporter`: the 1.2 types in `v1`, `build_export_with_activity` on top of
  `build_export_with_entries`, and `ticket_keys`. It still reads nothing itself; the
  input (`ActivityInput`) carries the stored revisions, and the builder alone decides
  which fields reach the file.
- Desktop: `export_json(startDate, endDate, includeEntries, includeActivity)`; the result
  counts the events written (`eventCount`).

### MCP (Stage 11)

The planned MCP server reuses this contract: it serves the same activity only when
started with `--include-development-activity` (decision G).

## Consequences

- An AI reading a 1.2 file can name the merge request, commit or ticket behind each
  approved entry and see the work no entry covers, without the file revealing the
  employer's GitLab address, code, or other people.
- Titles and branch names are not affected by the window-title setting: they describe
  your own work in your repositories. The Export dialog says so when the switch is on.
- Requests opened before the range but merged in it, and pushes to a request, are not
  events yet; adding them later is a compatible change (new values of an open enum).
- No schema migration, no new provider calls, no change to tracking, the Day review or
  the 1.0 and 1.1 outputs.
