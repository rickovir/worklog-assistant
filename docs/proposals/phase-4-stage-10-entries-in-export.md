# Worklog Assistant – Phase 4 Stage 10 (approved entries in the JSON export) proposal

- Status: Approved (decisions A–G as proposed); Stages 10.1, 10.2, 10.3, 10.4 and 10.5 implemented.
  Contract: ADR-0019.
- Date: 2026-12-16
- Scope: add your **approved** Day review entries (ADR-0018 allocations) to the JSON
  export as schema version **1.1**, keeping 1.0 unchanged and still producible. Includes
  one Stage 9 follow-up: a warning before approving entries that changed since you
  decided. No MCP server, Jira, AI or new monitoring. No schema migration. Tracking rows,
  the dashboard and the day review's behaviour stay as they are.

## 1. What exists today (and gets reused)

| Piece | Where | Reuse in Stage 10 |
|---|---|---|
| Contract types `ExportDocument`, `Day`, `RangeSummary`, … (`schemaVersion` "1.0") | `worklog-exporter/src/v1.rs` | Extended with optional 1.1 fields; nothing existing changes |
| `build_export(days, tz, records, policy, options)` | `worklog-exporter/src/build.rs` | Unchanged for 1.0; a second input carries the entries for 1.1 |
| Golden example + contract tests | `docs/schema/activity-export-v1.example.json`, `tests/contract.rs`, `tests/pipeline.rs` | The 1.0 golden file stays and must stay byte-identical; a 1.1 golden file is added |
| One-snapshot read `export_snapshot(start, end)` | `worklog-storage/src/reporting.rs` | Generalised so entries, projects and review inputs are read in the **same** transaction |
| `Allocation` (status, origin, project, category, note, slices, unobserved range, evidence uids, basis) | `worklog-correlation/src/allocation.rs` | Source of the exported entries |
| `SliceReader::changes(&Allocation)` → `AllocationChange` codes (`sliceMissing`, `sliceOutsideRow`, `projectChanged`, `categoryChanged`, `evidenceMissing`, `evidenceNotSeenUpstream`, `evidenceUnavailable`) | `worklog-correlation/src/allocation.rs` | Exported as-is, so the file says what the Day review says |
| `day_review_data(day)` (records, contexts, rules, evidence, allocations of one day) | `worklog-storage/src/day_review.rs` | Its reads are reused per day, but inside one snapshot (see §4) |
| `allocations_touching(day)` | `worklog-storage/src/allocations.rs` | Selection by `local_date` |
| `StoredProject` (id, name, description, archived_at) | `worklog-storage/src/projects.rs` | Project id and name only |
| `export_json(startDate, endDate)` command, `ExportPanel.tsx` | desktop | Gains one flag and one checkbox |
| `approve_allocations(ids)`, `DayReviewEntries.tsx` | desktop | Approve flow gets the change warning (§7) |

What is deliberately **not** in v1.0 today: anything from Stage 9. ADR-0018 says "JSON
Export v1.0 is unchanged. Allocations are not exported in Stage 9."

## 2. JSON schema 1.1

### Versioning: why a minor version is enough

ADR-0007 allows a minor version to add **optional fields**. Everything below is new,
optional and ignorable, and nothing in 1.0 is removed, renamed, retyped or given a new
meaning. A 1.0 consumer that follows the reading rules (check `schema`, accept major 1,
ignore unknown fields) reads a 1.1 file correctly and simply does not see the entries.

**1.0 stays supported** in two ways:

1. The exporter can still write 1.0: with entries switched off, the output is
   byte-identical to today's (`schemaVersion: "1.0"`, no new keys). The existing golden
   test enforces this.
2. Every 1.1 file is also a valid 1.0 file for a 1.0 reader.

Files carry `"schemaVersion": "1.1"` only when entries were requested. An export with
entries requested but none approved still says 1.1 and has empty lists, so "no approved
entries" is explicit, not ambiguous with "not exported".

### Example (additions only)

The day from the 1.0 example, with one approved entry of observed time and one of time
added but not observed. Existing 1.0 fields are elided as `…`.

```json
{
  "schema": "worklog-assistant/activity-export",
  "schemaVersion": "1.1",
  "…": "…",
  "projects": [
    { "id": 3, "name": "Worklog Assistant", "archived": false }
  ],
  "summary": {
    "…": "…",
    "entries": {
      "approvedCount": 2,
      "observedActiveMs": 1500000,
      "observedIdleMs": 300000,
      "unobservedMs": 1800000,
      "draftCount": 1,
      "changedCount": 0
    }
  },
  "days": [
    {
      "date": "2026-12-07",
      "…": "…",
      "entries": {
        "summary": {
          "approvedCount": 2,
          "observedActiveMs": 1500000,
          "observedIdleMs": 300000,
          "unobservedMs": 1800000,
          "draftCount": 1,
          "changedCount": 0
        },
        "approved": [
          {
            "id": 41,
            "kind": "observed",
            "origin": "suggestion",
            "projectId": 3,
            "category": "development",
            "note": "Export contract tests",
            "approvedAt": "2026-12-07T12:01:10.000Z",
            "observedActiveMs": 1500000,
            "observedIdleMs": 300000,
            "unobservedMs": 0,
            "ranges": [
              { "type": "activity", "sessionId": 7, "start": "2026-12-07T02:00:00.000Z", "end": "2026-12-07T02:25:00.000Z", "durationMs": 1500000 },
              { "type": "idle", "sessionId": 7, "start": "2026-12-07T02:31:00.000Z", "end": "2026-12-07T02:36:00.000Z", "durationMs": 300000 }
            ],
            "evidence": { "commit": 2 },
            "changes": []
          },
          {
            "id": 44,
            "kind": "unobserved",
            "origin": "unobserved_manual",
            "projectId": null,
            "category": "meeting_discussion",
            "note": null,
            "approvedAt": "2026-12-07T12:02:00.000Z",
            "observedActiveMs": 0,
            "observedIdleMs": 0,
            "unobservedMs": 1800000,
            "ranges": [
              { "type": "unobserved", "sessionId": null, "start": "2026-12-07T05:00:00.000Z", "end": "2026-12-07T05:30:00.000Z", "durationMs": 1800000 }
            ],
            "evidence": {},
            "changes": []
          }
        ]
      }
    }
  ]
}
```

### Field reference (new in 1.1)

| Field | Meaning |
|---|---|
| `projects[]` | Projects referenced by any exported entry: `id`, `name`, `archived`. Nothing else (no description, aliases or repositories). |
| `summary.entries`, `days[].entries.summary` | `approvedCount`; observed time in approved entries split into `observedActiveMs` and `observedIdleMs`; `unobservedMs` (time you added that was not observed, **never** part of any observed or tracked total); `draftCount` (entries still in draft: the day's review is not finished); `changedCount` (approved entries with at least one change since you decided). Range values are sums of the days. |
| `days[].entries.approved[]` | Approved entries whose `local_date` is this day, in start order. Drafts and rejected entries are never exported, only counted (drafts). |
| `…approved[].id` | Allocation id, stable within one database; ids are never reused (ADR-0018 §9.6). |
| `kind` | `observed` (activity/idle ranges) or `unobserved` (time you added). Open enum. |
| `origin` | `suggestion`, `suggestion_edited`, `manual`, `unobserved_manual`. Open enum. |
| `projectId` | A `projects[].id`, or `null` (category-only entry). |
| `category` | One of the seven category codes, or `null`. `unclassified` means "reviewed, purpose not recorded". Open enum. |
| `note` | Your note as written (≤ 2000 characters), or `null`. See decision B. |
| `approvedAt` | When you approved it. |
| `observedActiveMs` / `observedIdleMs` / `unobservedMs` | Exactly the sums of the matching `ranges`. |
| `ranges[]` | `type` (`activity`, `idle`, `unobserved`; open enum), `sessionId` (`null` for unobserved time and for a row no longer stored), `start`, `end`, `durationMs`. Adjacent stored slices of the same type and session are joined; row ids are not exported. |
| `evidence` | Count of your linked events per evidence kind code (`commit`, `pull_request`, `review`, …; only kinds present; `unknown` when a linked event's kind can no longer be read). Uids are not exported in 1.1 (decision C). |
| `changes[]` | Codes from the Day review's change detection at export time: `sliceMissing`, `sliceOutsideRow`, `projectChanged`, `categoryChanged`, `evidenceMissing`, `evidenceNotSeenUpstream`, `evidenceUnavailable`. Each code appears once, without slice details or before/after values. Open enum. An entry is exported even when changed (decision D). |

### Consumer rules (added to the schema document)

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

## 3. Design explanations

### Which entries, under which day

- **Approved only** (decision A). Drafts are counted, rejected entries are invisible.
- An entry belongs to its stored `local_date`. It appears under that date when the date
  is in the exported range, even if the OS time zone has changed since (its ranges are
  UTC instants, so they stay exact; the day's `start`/`end` may then not contain them).
  This follows the Day review, which also selects by `local_date` first.
- Entries are never clipped, merged with each other or split across days.

### Totals and invariants (tested)

- Per entry: `observedActiveMs + observedIdleMs + unobservedMs = Σ ranges.durationMs`,
  and `unobservedMs > 0` exactly when `kind == unobserved`.
- Per day and range: the summaries are the sums of the entries.
- `observedActiveMs` of a day is at most the ledger's observed activity of that day and
  `observedIdleMs` at most its idle time **unless** the entry has `sliceMissing` or
  `sliceOutsideRow` (orphaned time is exported as you decided it and flagged).
- No 1.0 field's value changes when entries are switched on (property test over random
  days: build with and without entries, compare the 1.0 projection).

### Snapshot consistency

Everything comes from **one** read transaction on a read-only connection: sessions,
activities, idle periods, the privacy policy, window contexts, category rules, evidence
markers, allocations and projects. Today `day_review_data` opens its own transaction via
`export_snapshot` and then reads the rest outside it; that is fine for the UI but not
for a file. Stage 10 moves the SQL into helpers that take a `&Connection`/`&Transaction`
so both the Day review and the export call the same code (the Day review's behaviour
does not change).

### Privacy

- Entries carry only ids, codes, times, your project names and your notes. No window
  title, process name, path, alias, repository URL, evidence uid or rule pattern.
- Change codes are exported without their `before`/`after` values (those hold project ids
  and categories only, but the code is what a consumer needs).
- Notes are free text you wrote and may name a customer. They are exported by default
  because a worklog description is what Jira needs; the panel says so (decision B).
- Projects appear only if an exported entry uses them; their descriptions never.
- Evidence uids are left out: a GitLab uid contains the instance key derived from its
  address, and a commit SHA identifies a private repository's content. Counts per kind
  are enough to say "backed by 2 commits". Adding uids later is a compatible minor
  change; removing them would not be (the ADR-0007 principle: start minimal).

## 4. Crate and module structure

```
crates/worklog-exporter/
  Cargo.toml                 + worklog-correlation (pure; already depends only on core + evidence)
  src/v1.rs                  + optional fields: ExportDocument.projects, RangeSummary.entries,
                               Day.entries; new types EntriesSummary, DayEntries, Entry, EntryKind,
                               EntryRange, EvidenceCounts, ChangeCode.
                               All `#[serde(default, skip_serializing_if = "Option::is_none")]`.
                               SCHEMA_VERSION stays "1.0"; + SCHEMA_VERSION_1_1 = "1.1".
  src/entries.rs             NEW: Allocation + changes → v1 Entry (join ranges, sums, counts)
  src/build.rs               build_export unchanged in signature; + build_export_with_entries(…, &EntryInput)
                               which calls build_export and fills the optional parts
  tests/contract.rs          1.0 golden unchanged; + 1.1 golden, invariants, "1.0 projection unchanged"
  tests/pipeline.rs          + store → snapshot with entries → JSON: no title/process/path/uid in text

crates/worklog-storage/
  src/reporting.rs           export_snapshot keeps its behaviour; its SQL moves into *_in(&Connection) helpers
  src/day_review.rs          day_review_data uses the same helpers (behaviour unchanged)
  src/export_entries.rs      NEW: entries_snapshot(days) -> EntrySnapshot { records, policy, per-day
                               review data, approved allocations, draft counts, projects } in one transaction

apps/desktop/src-tauri/src/commands.rs
  export_json(startDate, endDate, includeEntries: bool)   computes changes per day with SliceReader,
                                                          builds 1.0 or 1.1, result adds entryCount

apps/desktop/src/
  api.ts                     exportJson(start, end, includeEntries)
  components/ExportPanel.tsx  checkbox "Include approved entries" + note about notes and drafts
  components/DayReviewEntries.tsx  warning before approving changed entries (§7)

docs/
  adr/0019-entries-in-export.md           NEW
  schema/activity-export-v1.md            1.1 sections, consumer rules 1–5 above
  schema/activity-export-v1.1.example.json NEW golden; the 1.0 example stays
  adr/0007, adr/0018, README, DATABASE.md  cross-references only
```

`worklog-core` and the tracker do not change. No migration: schema version stays 9.

## 5. Dependencies

No new external crates and no new npm packages. `worklog-exporter` gains a workspace
dependency on `worklog-correlation` (pure, no I/O).

## 6. Export UI

- A checkbox in the export panel: **Include approved entries (schema 1.1)**. Default per
  decision E.
- When checked, a note: "Approved entries are included with their notes. Drafts are
  counted but not exported." If any day in the range has drafts or changed approved
  entries, the result message says how many, so you can finish the review first.
- Result message adds the number of exported entries.

## 7. Follow-up folded in: warn before approving changed entries

Approving an entry flagged "changed since you decided" now matters, because it is what
gets exported. In `DayReviewEntries.tsx`, **Approve** and **Approve selected** show an
inline confirmation when any selected entry has changes, listing the change in words
(as the entry list already does) with **Approve anyway** and **Cancel**. Frontend only;
`approve_allocations` is unchanged (it already re-checks every slice and refuses orphaned
ones). The other two follow-ups (choosing the merge target, history of merged-away
entries) stay out of this stage.

## 8. Incremental plan

Each step ends with `cargo fmt`, `cargo clippy --workspace --all-targets -- -D warnings`,
`cargo test --workspace`, and `npx tsc --noEmit` + `npm run build` where the frontend
changes, plus a report of changed files. In-memory and temporary databases only.

| # | Step | Tests |
|---|---|---|
| 10.1 | ADR-0019; v1.1 types in `v1.rs`; `entries.rs` mapping; `build_export_with_entries` | Unit: observed, idle-allocated and unobserved entries; range joining; sums; evidence counts; change codes deduplicated; drafts counted; rejected absent; entry under its `local_date` after a time-zone change; 1.0 output byte-identical (existing golden); 1.0 projection equal with and without entries (property test); unknown-field round trip |
| 10.2 | Storage: `*_in` helpers, `entries_snapshot` in one transaction; Day review unchanged | Day review fixtures unchanged; snapshot sees a consistent state while a writer changes an allocation; read-only connection refuses writes; only referenced projects returned |
| 10.3 | Golden 1.1 example + schema document + pipeline test | Golden comparison; serialized file contains no window title, process name, path, evidence uid or project description |
| 10.4 | Desktop: `includeEntries` flag, change computation per day, result counts | Command argument handling; 1.0 when off |
| 10.5 | UI: export checkbox and notes; approve warning | `tsc`, `npm run build`; browser-pane check with a mocked `invoke` |
| 10.6 | Docs and final check: README, DATABASE.md (read path only), ADR-0007/0018 cross-references | Full report |

## 9. Risks and compatibility concerns

| Risk | Mitigation |
|---|---|
| A 1.1 change leaks into 1.0 output | New fields are `Option` + `skip_serializing_if`; the 1.0 golden file must stay byte-identical; projection property test |
| Consumers add unobserved time to observed totals | Separate fields named `unobserved…`, never inside `trackedMs`/`activeMs`; consumer rule 2; schema doc and ADR say it twice |
| Notes contain sensitive text | Exported only from approved entries, only when entries are switched on; the panel says notes are included; decision B can turn them off |
| Snapshot drift between rows and entries | One read transaction for everything (§3); helpers shared with the Day review |
| Changed or orphaned approved entries | Exported with `changes` codes and counted in `changedCount`; the approve warning reduces how often it happens |
| Time-zone change between deciding and exporting | Entries stay under their `local_date` with exact UTC ranges; tested |
| Export becomes slower (review data per day) | Release timing for a day of 5,000 rows is ~1.5 ms for the ledger and ~20 ms for the review; 31 days stays well under a second. Measured in 10.2. |
| Day review behaviour changes during the refactor | Existing Day review tests unchanged and passing; refactor limited to moving SQL into `*_in` helpers |
| Format grows in ways the MCP design later regrets | Minimal start: counts instead of uids, codes instead of before/after; anything more is a compatible 1.2 |

## 10. Decisions needed

Defaults apply unless changed:

| | Decision | Default |
|---|---|---|
| A | Which entries are exported | **Approved only**; drafts counted (`draftCount`); rejected not mentioned |
| B | Notes | **Included** (they are the worklog description); stated in the panel |
| C | Evidence | **Counts per kind only**; no uids, SHAs or URLs in 1.1 |
| D | Approved entries changed since you decided | **Exported, flagged** with change codes and counted; never dropped |
| E | Export panel checkbox default | **On** (writes 1.1); off writes the unchanged 1.0 file |
| F | Version | **1.1** (minor, additive) rather than 2.0; 1.0 stays producible and its golden file frozen |
| G | Approve warning for changed entries | **In this stage**, frontend only |
