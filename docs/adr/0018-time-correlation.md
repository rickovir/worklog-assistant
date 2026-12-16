# ADR-0018: Time correlation and the day ledger

- Status: Accepted (Stages 9.1–9.6 implemented)
- Date: 2026-12-10
- Builds on: ADR-0002 (window-title privacy), ADR-0005 (tracking semantics), ADR-0006
  (daily reporting), ADR-0008 (evidence model), ADR-0014 (project mapping), ADR-0017
  (window context resolver)

## Context

Worklog Assistant must represent a working day as it was observed, not only coding
time. A day includes coding, discussions and meetings, research, reviews, planning,
context switching, idle time and breaks. Non-coding activity is not unproductive, and
idle time can be an in-person meeting.

Stage 9 separates two things:

- **Activity Log**: what was observed. Stored rows that are never altered.
- **Worklog Recommendations**: suggested interpretations that you review, edit, split,
  merge, approve or reject. A recommendation never becomes an approved worklog by itself.

The guiding principle: record everything observable, classify conservatively,
recommend transparently, and let the user make the final decision.

## Decisions (Stage 9 as a whole)

- **One pure crate, `worklog-correlation`.** It depends on `worklog-core` and, since
  Stage 9.3, `worklog-evidence`. No I/O, no
  clock, no AI, deterministic and independent of input order.
- **Interpretations are computed when read.** Suggestions are recomputed from the
  current rows, mappings, rules, privacy policy and evidence (as in ADR-0017). Only your
  decisions are stored.
- **Categories** are a fixed set: `development`, `meeting_discussion`,
  `research_documentation`, `review_testing`, `planning_coordination`, `other_work` and
  `unclassified`, plus an optional note. A category comes only from a rule you wrote,
  from eligible own development evidence (Medium confidence, never creating duration),
  or from your decision. Otherwise it is `unclassified`. Generic applications get no
  category of their own. Starter rules are opt-in and disabled by default.
- **Evidence events are markers, not durations.** Commit author times, pull and merge
  request times, reviews and comments may raise confidence. They never create or extend
  observed time, and their absence never lowers anything.
- **Idle time always stays visible** and is never equated with unproductive time. Only
  you can allocate it, for example to a meeting.
- **Time that was not observed** can be added by you as `unobserved_manual` time, always
  reported separately from observed time.
- **Allocations** (Stage 9.4) reference explicit time ranges of activity or idle rows.
  There is no foreign key to the v1 rows; orphaned ranges are detected explicitly. Every
  change is written to an append-only audit table. Projects with allocations cannot be
  deleted; archive them instead.
- **Grouping thresholds** start as constants: 5 minutes of interleaved activity, 15
  minutes of idle, a 10-minute commit window, and 30 switches an hour for "fragmented".
- **JSON Export v1.0 is unchanged.** Allocations are not exported in Stage 9. (Stage 10,
  ADR-0019, exports approved entries as schema 1.1; 1.0 stays unchanged and producible.)

## Stage 9.1: the day ledger

`build_day_ledger(day, records, gap_threshold, live, now)` takes exactly the inputs of
`build_daily_dashboard` (ADR-0006): the day's sessions, activities and idle periods
(privacy-filtered on read), the tracker's gap threshold and the live tail. It returns a
partition of the day window.

### Segments

Every millisecond of `[day.start, day.end)` belongs to exactly one segment:

| Segment | Meaning |
|---|---|
| `activity` | Part of a stored activity row |
| `idle` | Part of a stored idle period, with its reason (`inactivity` or `locked`) |
| `liveTail` | The running session's open segment from its last checkpoint to `now`: shown, not final |
| `unrecordedGap` | Inside a session, nothing recorded. `long` when longer than the gap threshold (the dashboard's "unrecorded"); shorter holes between polls are accounted too |
| `notTracking` | Outside every session |

Segments are in time order, touch each other, never overlap, and neighbours with the
same owner are merged.

### Ownership

1. Each row is clipped to its session's span and to the day. The session's end uses the
   dashboard's rule: `now` (or the last heartbeat, if later) for the live session, the
   last heartbeat for an active session of another process, otherwise `ended_at`.
2. **When rows claim the same instant, the one that started first owns it.** Ties go to
   activity, then idle, then the live tail, then the lower row id. The losing claim is
   reported as an `overlappingRows` anomaly and is not counted.
3. Time inside a session that no row owns is an unrecorded gap of the session that
   started first. Time outside every session is not tracking.

### Anomalies

Anomalies are reported, never hidden and never repaired in storage:

- `overlappingRows`: two rows claim the same time, within a session or across
  sessions.
- `overlappingSessions`: two session spans overlap.
- `rowOutsideSession`: part of a row lies outside its session's span. It is not counted,
  as on the dashboard.
- `rowWithoutSession`: the row's session is not among the inputs.
- `invertedRow`: the row ends before it starts.

### Accounting invariants

`DayLedger::check` verifies these. Debug builds assert them on every build, and every
test checks them:

- The segments cover the window exactly, from its start to its end, without gaps or
  overlaps. Every segment is non-empty and its duration equals its bounds.
- `window = observed (activity + inactivity + locked) + live tail + unrecorded + short
  gaps + not tracking`, to the millisecond. The window is 23, 24 or 25 hours, or 23½ or
  24½ in zones with half-hour DST.
- The totals are exactly the sums of the segments.
- **Conservation:** for every row, its claimed time within its session and the day is
  either owned or discarded as overlap. Nothing is lost and nothing is invented.
  `overlapDiscarded` lies outside the partition.
- The result does not depend on the order of the input rows or sessions.

The design proposal listed "overlap discarded" as a term of the partition. That was
wrong: discarded time is a second claim on time that is already owned, so it is reported
beside the partition, not inside it.

### Sessions

Each session's part of the day records `live` and `closed`. Only rows of closed
(stopped or interrupted) sessions are final: the tracker still extends, and can delete,
the open row of an active session (`apply_update` discards a segment). Later stages
therefore allocate only rows of closed sessions.

### Reconciliation with the dashboard

`reconcile(ledger, dashboard_summary)` compares, for the same inputs: active,
inactivity, locked, tracked and unrecorded time, the session count and the interrupted
count. Neither report is changed.

- Without overlapping rows or sessions, all metrics match exactly. This is verified on
  1,200 seeded random days, including DST days, live sessions and sessions crossing
  midnight.
- With overlaps, the dashboard counts every row in full. Its active, idle and tracked
  time then exceed the ledger's by exactly the discarded overlap
  (`dashboardCountsOverlapTwice`). The dashboard's unrecorded time is measured per
  session, so it can differ there (`differsWithOverlaps`).
- The dashboard does not count in-session holes up to the gap threshold anywhere. The
  ledger reports them as `shortGapMs`, so the dashboard's tracked plus unrecorded time can
  be less than the session span. This is not a discrepancy in observed time.

**Where overlaps come from.** Within a session, the tracker prevents overlap: it drops
samples after a backwards clock jump (ADR-0005). Across sessions nothing prevents it. A
session started after the clock was set back can begin before the previous session's
recorded end, and the dashboard then counts that time twice. Dashboard behaviour is left
unchanged (ADR-0006). The ledger counts each instant once and reports the overlap.

## Stage 9.2: category rules

A rule maps an **application** (process name) or a **window-title keyword** to one of
the six categories. Rules are the only source of a category in this stage; evidence
(9.3) and your decisions (9.4) come later.

- **Matching.** Applications match ignoring case and a trailing `.exe` (as privacy
  rules do), so `Slack`, `slack.exe` and `SLACK.EXE` are one rule; a path is refused.
  Title keywords use the words of project aliases (ADR-0014): lowercase runs of letters
  and digits, matched as consecutive whole words, at least 3 letters or digits, at most
  100 characters. `pull request` matches "Fix · Pull Request #12" but not "pull
  requests".
- **Privacy first.** Rules see the rows after the current privacy policy (ADR-0002). An
  excluded row matches nothing (`excluded`); a redacted or missing title is never
  matched by a keyword, so only application rules can apply.
- **No guessing.** No rule, no category: the time is `unclassified`. When rules of
  different categories match one activity it is a `conflict` and nothing is chosen.
  Rules of the same category agree. Disabled rules are ignored.
- **Starter rules** (`STARTER_RULES`): a few meeting applications (Teams, Zoom, Slack)
  and phrases ("pull request", "merge request", "stack overflow"). Browsers, editors and
  mail are deliberately absent. Nothing is added until you ask; what is added is
  switched off, and a rule you already have for the same application or keyword is
  kept as it is.
- **Day totals** (`classify_day`) are taken from the ledger, so every instant counts
  once: `activity = Σ categories + conflict + unclassified + excluded`, where activity
  is the ledger's stored plus live-tail activity time. The live tail takes the category
  of the activity it extends. Idle time is reported beside the totals and never
  categorized. A property test checks the partition on random days with overlaps.
- **Storage** (migration 0008): `activity_category_rules`, configuration only, unique by
  `(match_kind, match_key)`; the schema refuses `unclassified` as a target. Nothing is
  stored per activity and no tracking row is touched (tested by comparing raw rows
  before and after every rule change). `storage` now depends on `correlation` for the
  rule types.
- **UI.** "Activity categories" on the dashboard: add, switch on and off, recategorize
  and remove rules; add the starter rules; the selected day's time per category, the
  conflicts with the rules involved, and the applications with the most unclassified
  time. The dashboard totals and JSON Export v1.0 are unchanged.

## Stage 9.3: suggestions

`build_day_review` (pure) turns the ledger, the privacy-filtered activities, their
window contexts (ADR-0017), the category rules and your evidence into suggestions. The
read-only command `get_day_review(date)` returns them; nothing is stored.
`SqliteStore::day_review_data` reads the inputs, and evidence that cannot be read gives
the review without evidence (`evidenceUnavailable`) instead of an error.

- **Atoms** are the ledger's activity segments, so every instant counts once. Idle
  segments and excluded applications are listed beside the suggestions and never
  suggested; the live tail is shown in the totals only.
  `suggested + excluded = observed activity` and `idle = observed idle`, checked on
  every test fixture and on random days.
- **Grouping key** is the project status (resolved project, ambiguous candidates, or
  unresolved) and the category **your rules** give. Two atoms of one key join when the
  time between them holds at most 5 minutes of other activity, less than 15 minutes of
  idle time and no long unobserved stretch (a gap over the tracker threshold, or not
  tracking). A suggestion's duration is its own atoms only; the rest of its span is
  reported as interleaved activity, idle and unobserved time.
- **Evidence links.** Your own events (never other people's) whose project resolves to
  the atom's project and that occurred from the atom's start to 10 minutes after its
  end. Commit times are author times. Events linked to nothing are still listed as
  markers. Evidence is applied **after** grouping: it adds support and, when no rule
  matched, a category (a commit suggests `development`; a review, approval,
  unapproval or review comment suggests `review_testing`; both together suggest
  nothing). It never changes members, durations or ids; a test compares the review
  with, without and without readable evidence.
- **Confidence**, per dimension, with `overall` the lower:
  - project: `setByYou` (manual assignments only); `high` for a repository basis with
    a linked event or at least 3 repository atoms, unless fragmented; `low` for one
    atom under a minute found by a keyword only; otherwise `medium`; `unresolved` for
    ambiguous and unresolved;
  - category: `high` for a rule and agreeing evidence, `medium` for a rule or for
    evidence alone, `unresolved` for conflicts and `unclassified`.
  - Fragmented: more than 30 switches an hour over a span of at least 10 minutes.
- **Explanations** are codes with parameters (`repositoryInTitle`, `folderAlias`,
  `titleKeyword`, `manualAssignment`, `repeatedBasis`, `shortSingleAtom`,
  `ambiguousProject`, `unresolvedProject`, `categoryRule`, `categoryConflict`,
  `evidenceCategory`, `evidenceDisagrees`, `noCategoryRule`, `evidenceLinked`,
  `noDevEvents`, `evidenceUnavailable`, `fragmented`, `openSession`). They carry only
  ids and names you created; a test serializes a whole review and finds no title text.
- **`suggestion_id`** is the SHA-256 of the date, the project key, your rules' category
  and the sorted members `(activity, start, end)`. `ENGINE_VERSION` is 1.
- **Determinism.** Inputs in any order (rows, contexts, evidence, rules) give an equal
  review; tested with shuffles over 50 random days.
- **Performance.** 5,000 activities with 200 events: about 20 ms for ledger and review
  in a release build (budget 200 ms).

## Stage 9.4: your decisions

Migration 0009 (schema version 9) stores the only Stage 9 records that are kept: your
decisions (*allocations*), their time ranges (*slices* of activity and idle rows, or a
range of unobserved time), their evidence references and an append-only audit log. See
`docs/DATABASE.md` for the tables.

- **Model** (`worklog-correlation::allocation`, pure): `Allocation` with `status`
  (`draft`, `approved`, `rejected`) and `origin` (`suggestion`, `suggestion_edited`,
  `manual`, `unobserved_manual`). Project and category are both optional, so a
  category-only entry is possible; `unclassified` records "reviewed, purpose not
  recorded".
- **Basis snapshot.** When you decide, each slice's reading is stored: the project its
  window pointed at, your rules' category and the linked events (`SliceReader`, the
  same logic as the suggestions). Split and merge carry the readings with the slices.
- **Change detection on read (R9).** A decision never changes by itself. Reading the
  day compares each slice's current reading with the snapshot and reports
  `sliceMissing` and `sliceOutsideRow` (*orphaned*, R7), `projectChanged`,
  `categoryChanged`, `evidenceMissing`, `evidenceNotSeenUpstream` and
  `evidenceUnavailable`.
- **Decisions win over suggestions.** Draft and approved slices remove their time from
  the atoms, the idle list and the excluded list before grouping, so allocated time is
  never suggested. Interleaved sums are clipped to the uncovered time.
  `suggested + excluded + allocated activity = observed activity` and
  `idle + allocated idle = observed idle`, checked on every fixture. Unobserved time you
  add (R2) is totalled separately (`unobservedManualMs`) and never enters observed
  time. A rejected decision takes no time; a suggestion whose id matches a rejected one
  is still suggested and marked `rejected`.
- **Validation** in the storage layer, in the write transaction; any refusal rolls the
  whole change back: inside the day and the row, the session finished, no overlap with
  other draft or approved slices, unobserved time clear of recorded time, project
  existing and active, note at most 2000 characters. Approving several entries is all
  or nothing and re-checks every slice. Approved entries are read-only until reopened;
  only drafts and rejected entries can be deleted.
- **Audit.** Every create, edit, split, merge, approve, reject, reopen and draft
  deletion writes one event with before and after snapshots (ids and codes, never
  titles). A history lists an entry's own events and those naming it as related.
- **Projects (R4).** A project used by any decision cannot be deleted
  (`ProjectError::HasAllocations`, "archive it instead"), enforced again by
  `ON DELETE RESTRICT`.
- **Commands.** `get_day_review` now returns the decisions with their changes and the
  new totals. The write commands come with the editing UI (Stages 9.5 and 9.6).

## Stage 9.5: reviewing the day

The **Day review** panel (`DayReviewPanel.tsx`) shows the selected day: an overview
(observed activity, time in your entries, time to review, idle time "shown, not
judged", excluded applications, unobserved time you added), a timeline with lanes for
suggestions, your entries, idle and excluded time, and your development events, the
suggestions with their confidence per dimension and explanations in words, and your
entries with what changed since you decided.

- **Accept** stores a draft (`accept_suggestion(date, suggestionId, projectId?)`).
  **Reject** stores a rejected entry (`reject_suggestion(date, suggestionId)`); its
  time stays unallocated and the suggestion is shown as rejected. **Undo** deletes the
  draft or rejected entry (`delete_allocation`); approved entries are refused.
- **The backend decides what is accepted.** The command takes only the id: the storage
  layer (`SqliteStore::accept_suggestion`) rebuilds the review from the stored rows,
  finds the suggestion, and stores its members, evidence and readings. An id that is no
  longer suggested ("this suggestion changed; reload"), a rejected suggestion, a
  running session, or a suggestion with neither project nor category is refused. The
  write is validated again as in Stage 9.4.
- **Ambiguous projects** are never decided for you: you may pick one of the candidate
  projects (the entry is then `suggestion_edited`) or accept the category only.
- The decision records the IANA time zone and the UTC offset at the start of the day.
- Approving, editing, splitting, merging, manual and unobserved entries and the
  history drawer come with Stage 9.6.

## Stage 9.6: editing your entries

The entry list of the Day review (`DayReviewEntries.tsx`) edits your decisions. Every
write goes through the Stage 9.4 storage operations, so it is validated in one write
transaction (a refusal rolls back everything) and writes one audit event per entry it
changes. Refusals reach the UI as `invalid_input` with the storage layer's message;
the form stays open so nothing typed is lost.

- **Edit** a draft (`edit_allocation(allocationId, projectId, category, note)`): all
  three fields are sent and set (`null` clears one). Only active projects are offered;
  an archived project already on the entry is shown and may be kept, never chosen anew
  (the storage layer refuses it). Categories are the fixed set, `unclassified`
  included; reclassifying is editing the category. Notes are trimmed and at most 2000
  characters. A suggestion's origin becomes `suggestion_edited`.
- **Split** a draft (`split_allocation(allocationId, split)`) at a local time
  (`{kind: "at"}`, the only way for unobserved time) or by chosen stored ranges
  (`{kind: "slices"}`); both parts keep project, category and note.
- **Merge** two or more selected drafts of observed time into the earliest
  (`merge_allocations(targetId, otherIds)`); unobserved time and other days are refused.
- **Approve** one draft or all selected drafts at once (`approve_allocations(ids)`, all
  or nothing, each re-checked against its rows). **Reopen** an approved or rejected
  entry (`reopen_allocation`), **reject** a draft (`reject_allocation`, its time
  returns to the suggestions), and **delete** a draft or rejected entry as before.
- **Entries from chosen time** (`allocate_time(date, slices, projectId, category,
  note)`): the UI offers the observed time that is in no entry yet (suggestion members,
  rejected suggestions' members, idle and excluded time), optionally cut to a from–to
  window. The storage layer (`SqliteStore::allocate_ranges`) reads the ranges against
  the day's stored rows and computes the basis snapshot itself (`SliceReader::basis`),
  as `accept_suggestion` does; a range whose row is not in the day or that is outside
  its row is refused before the Stage 9.4 checks run. The origin is `manual`.
- **Time not observed** (`add_unobserved_time(date, start, end, …)`,
  `SqliteStore::add_unobserved_time`): origin `unobserved_manual`, refused where
  anything was recorded. It is listed in its own section, "Added, not observed", with
  its own total, and never added to observed time; the timeline axis widens to show it.
- Manual and unobserved entries need a project or a category (as accepting does).
- **History drawer** (`allocation_history`): every event of the entry, oldest first,
  rendered as field differences (project, category, note, status, origin, time ranges,
  number of linked events); a split names the new entry and what moved, a merge the
  entries it took in. Snapshots hold ids, times and codes only, so no window title can
  appear.
- **Ids are never reused.** `allocations.id` is a plain rowid, which SQLite reuses
  after the highest row is deleted (a merge or an undo); a new entry would then inherit
  the removed entry's history. New ids are now one above the highest id the table or
  the audit log ever named. No schema change.

## Consequences

- Stages 9.2–9.6 build on one exact account of the day. Classification and allocation
  never have to deal with double counting.
- No schema, storage, tracker, exporter, core reporting, UI or JSON export change in
  Stage 9.1. Stage 9.2 adds one configuration table (schema version 8) and a rule
  editor; tracking rows, the dashboard and the export are unchanged. Stage 9.3 adds no
  schema change and writes nothing. Stage 9.4 adds decision and audit tables (schema
  version 9) that reference rows without altering them; deleting a project used by a
  decision is refused. Stages 9.5 and 9.6 add commands and UI only; tracking rows, the
  dashboard and JSON Export v1.0 are unchanged.
- Release-build timing: a day of 5,000 rows takes about 1.5 ms, and 50,000 rows (a
  switch every 1.7 s for 24 hours) about 14 ms.
