# ADR-0019: Approved entries in the JSON export (schema 1.1)

- Status: Accepted (Stages 10.1, 10.2, 10.3, 10.4 and 10.5 implemented)
- Date: 2026-12-16
- Builds on: ADR-0007 (JSON export contract), ADR-0018 (time correlation)
- Proposal: `docs/proposals/phase-4-stage-10-entries-in-export.md` (decisions A–G as
  proposed)

## Context

JSON Export 1.0 (ADR-0007) contains only what was observed. Your decisions about what
the time was *for* (ADR-0018 allocations, the Day review's entries) are kept in the
database but never leave the app. A future MCP server that drafts worklogs needs exactly
those decisions, without ever confusing time you added by hand with time that was
observed.

## Decisions

### Version

- Entries are added as schema **1.1**, a minor version: every new field is optional and
  nothing in 1.0 is removed, renamed, retyped or given a new meaning. A 1.0 reader that
  follows the reading rules (ignore unknown fields) reads a 1.1 file correctly.
- **1.0 stays producible.** `build_export` is unchanged and writes `"1.0"` with no new
  keys, byte-identical to before; the 1.0 golden file is frozen. `build_export_with_entries`
  writes `"1.1"`. It produces the same 1.0 fields (tested on random days) and adds the
  entries.
- A 1.1 file with no approved entries has empty lists, so "none approved" differs
  from "not exported".

### What is exported

- **Approved entries only** (decision A). Drafts are counted per day (`draftCount`),
  because a day with drafts has an unfinished review. Rejected entries are not mentioned.
- An entry belongs to its stored `local_date` and appears under that day when the date is
  in the range, even if the OS time zone changed since; its ranges are exact UTC instants.
  Entries are never clipped, split across days or merged with each other.
- `projects[]` lists only the projects an exported entry uses: id, name, archived.
- Per entry: id, `kind` (`observed` or `unobserved`), origin, project id, category, note
  (decision B), `approvedAt`, the three time totals, its ranges, evidence counts and
  change codes.
- **Observed and added time stay apart.** `observedActiveMs` (activity slices),
  `observedIdleMs` (idle slices you allocated) and `unobservedMs` (time you added) are
  separate fields. Unobserved time is never part of `trackedMs`, `activeMs` or any
  other 1.0 total.
- **Ranges** are the entry's stored slices, with adjacent slices of the same type and
  session joined. They carry `type` (`activity`, `idle`, `unobserved`), the session id
  (`null` for unobserved time and for a row no longer stored), start, end and duration. No
  row ids.
- **Evidence** is a count per evidence kind code (`commit`, `pull_request`, …; only kinds
  present), with `unknown` for linked events whose kind can no longer be read (decision
  C). No uids, SHAs or URLs: a GitLab uid contains the instance key derived from its
  address, and a SHA identifies repository content. Adding them later is a compatible
  minor change; removing them would not be.
- **Changes since you decided** are exported as the Day review's codes (`sliceMissing`,
  `sliceOutsideRow`, `projectChanged`, `categoryChanged`, `evidenceMissing`,
  `evidenceNotSeenUpstream`, `evidenceUnavailable`), each once, without slice details or
  before/after values. A changed entry is still exported (decision D) and counted in
  `changedCount`.
- Summaries per day and for the range: `approvedCount`, `observedActiveMs`,
  `observedIdleMs`, `unobservedMs`, `draftCount`, `changedCount`. The range values are
  the sums of the days.

### Ownership

- The 1.1 types live in `worklog_exporter::v1` beside the 1.0 types, separate from the
  domain types (`Category`, `EntryOrigin`, `ChangeCode` are the exporter's own enums).
- `worklog-exporter` now depends on `worklog-correlation` and `worklog-evidence` (both
  pure) for the input types. The caller computes change codes with the Day review's
  `SliceReader` and passes them in; the exporter does no reading or interpretation of
  its own.
- `worklog-storage` reads everything an export with entries needs in one read
  transaction (`SqliteStore::entries_snapshot(days)`: records, policy, allocations of
  the exported dates, their change codes, linked evidence kinds, projects). It computes
  the change codes itself, with the same `SliceReader` over the same per-day inputs as
  the Day review, and returns its own `EntriesSnapshot` type: storage does not depend on
  `worklog-exporter` (which already uses storage in its tests), and the caller moves the
  fields into `EntryInput`.

### Privacy

- Entries carry ids, codes, times, project names and your notes only. No window title,
  process name, path, alias, repository, evidence uid or rule pattern.
- Notes are free text you wrote. They are exported because they are the worklog
  description, and the export panel says so.

## Consequences

- One contract, two versions: consumers keep the same reading rules; the schema document
  adds rules for entries (never add unobserved time to observed time; a changed entry
  deserves a second look; drafts mean an unfinished review).
- A second golden file (`activity-export-v1.1.example.json`) protects the 1.1 format; the
  1.0 golden file protects 1.0.
- No schema migration and no change to tracking rows, the dashboard or the Day review.
