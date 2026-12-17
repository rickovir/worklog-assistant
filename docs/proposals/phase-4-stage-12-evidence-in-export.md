# Worklog Assistant – Stage 12 (development activity in the JSON export, schema 1.2) proposal

- Status: Approved 2026-12-17 (decisions A–G as proposed). Stage 12.1 (Read) done and
  committed. Stage 12.2 (Contract) done, not committed: `build_export_with_activity`
  writes schema 1.2 (`activity`, `repositories`, `activityIds`,
  `privacy.developmentActivity`), golden file `activity-export-v1.2.example.json`;
  12.3 (Ticket keys) next.
- Date: 2026-12-17
- Scope: export **what** you did in GitHub, GitLab and local Git, not only how many
  things. Today an approved entry exports `"evidence": {"commit": 3}`. With this stage it
  also says which commits and merge requests, so an AI reading the file can write a Jira
  (or other ticket) worklog whose description matches the day's time. Adds schema
  version **1.2**; 1.0 and 1.1 stay producible. No new monitoring, no new provider calls,
  no Jira writes, no AI inside the app, no schema migration.

## 1. Why the export looks empty today

You connected GitHub and GitLab and approved your Day review, and the export from
2026-12-17 shows:

- 27 approved entries, two of them with evidence: entry 18 `{"commit": 3}` and entry 24
  `{"pull_request": 2}`, both on project 3.
- Nothing else about your commits, pull requests or merge requests.

That is the 1.1 contract working as designed (ADR-0019, decision C):

1. Only **approved entries** carry evidence; there is no list of your events.
2. Only a **count per kind**: no title, number, branch, repository, SHA or URL.
3. An event is linked to an entry only when it is **yours**, its repository is mapped to
   the **same project** as the entry, and it happened between the entry's start and
   **10 minutes after its end** (`EVIDENCE_WINDOW_AFTER`). Events outside any approved
   entry, on an unmapped repository, or on another project are not in the file at all.

Approving in the Day review approves time entries, not the events themselves, so
approving does not add them either.

For your goal (feed the day's activity to an AI and have it write ticket worklogs with
descriptions that match the time), counts are not enough: the AI needs to know *which*
merge request or commit, its title and branch, and ideally the ticket key in it.

## 2. What exists today (and gets reused)

| Piece | Where | Reuse |
|---|---|---|
| Stored evidence with revisions; field privacy classes `identifier` / `descriptive` / `content` | `worklog-evidence` (ADR-0008, ADR-0011) | Source of the details; only `identifier` and `descriptive` fields are exported |
| `current_evidence_between(start, end)` | `worklog-storage/src/evidence.rs` | Reads a day's events inside the export snapshot |
| `Allocation.evidence` (uids linked to an entry) | `worklog-correlation/src/allocation.rs` | Links events to entries |
| `EvidenceMarker` (uid, kind, time, mine, project, still upstream) | `worklog-correlation/src/review.rs` | Same "mine" and project rules as the Day review |
| `build_export_with_entries`, 1.1 types, golden files | `worklog-exporter` | Extended with optional 1.2 fields |
| `export_json(start, end, includeEntries)`, Export dialog | desktop | Gains one flag and one switch |

What the connectors collect (unchanged):

- **Local Git:** your commits (subject, times, changed files and line counts; no branch).
- **GitHub:** pull requests, review requests, reviews, review comments.
- **GitLab:** merge requests, approvals and unapprovals, review requests, notes.
- Hosted commits are attached to their pull/merge request; standalone commits come from
  local Git only. So "commits on GitLab" appear as the merge request plus, if you also
  have the clone, the local commits.

## 3. Schema 1.2 in one picture

```jsonc
{
  "schemaVersion": "1.2",
  "privacy": { "...": "...", "developmentActivity": "details" },   // or "counts"
  "repositories": [                                                 // NEW, only those used
    { "id": "r1", "provider": "gitlab", "path": "team/msigh-dashboard", "projectId": 1 }
  ],
  "days": [{
    "...": "...",
    "activity": [                                                   // NEW: your events this day
      {
        "id": "e7",                       // file-local id, not the stored uid
        "kind": "merge_request",
        "repositoryId": "r1",
        "occurredAt": "2026-12-17T09:58:12Z",
        "action": "updated",              // opened | updated | merged | closed | reviewed | approved | commented | committed
        "number": 142,                    // MR/PR number; null for commits
        "title": "PROJ-881 Fix export of approved entries",   // MR/PR title or commit subject
        "state": "merged",
        "sourceBranch": "feature/PROJ-881-export",
        "targetBranch": "main",
        "shortSha": null,                 // 7-char SHA for commits
        "linesAdded": 120, "linesRemoved": 14,   // commits only, when known
        "ticketKeys": ["PROJ-881"],       // decision D
        "projectId": 1,
        "entryIds": [18]                  // approved entries this event is linked to ([] = none)
      }
    ],
    "entries": {
      "approved": [
        { "id": 18, "...": "...", "evidence": { "commit": 3 }, "activityIds": ["e5", "e6", "e7"],
          "ticketKeys": ["PROJ-881"] }
      ]
    }
  }]
}
```

Everything new is optional, so a 1.1 reader ignores it (ADR-0007's minor-version rule).
`evidence` counts stay exactly as in 1.1.

## 4. Which events are exported

- **Only yours** (`mine`), same rule as the Day review. Other people's commits, comments
  and reviews are never exported.
- **All of your events on the exported dates**, not only those linked to approved
  entries (decision A). Each carries `entryIds`, so a reader can tell "linked to an
  approved entry" from "you did this, but no approved entry covers it". That second group
  is exactly what was missing from your 2026-12-17 file.
- A day's events are those whose `occurredAt` falls in that local day.
- Events on a repository you excluded in Sources stay out (they are not stored anyway).
- A pull/merge request appears once per day per action you took on it (opened, pushed
  to, merged, reviewed, approved, commented), not once per stored revision.

## 5. Which fields, and which never

| Field | Privacy class (ADR-0008) | 1.2 |
|---|---|---|
| kind, action, state, number, times, line counts | identifier | Yes |
| title / commit subject, source and target branch | descriptive | Yes, with the switch on (§6) |
| repository path (`group/project`, `owner/repo`) | descriptive | Yes, with the switch on |
| short SHA (7 characters) | identifier | Yes (decision B) |
| ticket keys found in title, branch or subject | derived from descriptive | Yes (decision D) |
| web URL | descriptive | Decision C (proposed: no) |
| GitLab instance host, stored uid, full SHA, file paths | descriptive / identifier | **Never** |
| commit message body, MR/PR description, review and comment bodies | content | **Never** in 1.2 (decision E) |
| other people's names, logins, emails; reviewers | descriptive | **Never** |

The instance host stays out because it names your employer's GitLab address, and a
reader does not need it to write a worklog. Paths of changed files stay out because they
describe repository content beyond what a worklog needs.

## 6. Turning it on

- The Export dialog gets a switch under "Include approved entries":
  **"Include development activity (titles, branches, numbers)"**, off by default
  (decision F). Off: the file is 1.1, exactly as today. On: 1.2.
- The privacy summary in the dialog says what the switch adds, and the file records it in
  `privacy.developmentActivity`.
- Your window-title setting does not affect this switch; titles of merge requests are
  your own work, while window titles can be anything on screen.

## 7. MCP server (Stage 11)

Stage 11 is approved but not built. It reuses the export contract, so it would serve 1.2
the same way: `get_entries` and `get_day` include `activity` when the server is started
with `--include-development-activity` (decision G). Building Stage 12 first means the
MCP server has the data your goal needs from day one.

## 8. Stages

| Stage | What | Checks |
|---|---|---|
| 12.1 Read | `entries_snapshot` (read with `export_snapshot`) also reads your events of the range and the repositories they use, in the same transaction | Storage tests: other people's events and excluded repositories never returned |
| 12.2 Contract | 1.2 types beside 1.1; builder maps events to `activity`, links `entryIds` / `activityIds`; file-local ids | 1.0 and 1.1 golden files byte-identical; new 1.2 golden file; privacy sentinel test (no host, uid, full SHA, body, path, other person) |
| 12.3 Ticket keys | Extract `[A-Z][A-Z0-9]+-\d+` from title, branch and subject; dedupe; per event and per entry | Unit tests with branch styles (`feature/PROJ-1-x`, `PROJ-1_x`, lowercase not matched) |
| 12.4 Command and UI | `export_json(..., includeActivity)`; switch and summary in the Export dialog; mock updated | tsc, build, dialog checked in both themes |
| 12.5 Docs | ADR-0020, schema doc section for 1.2 with consumer rules (an event is not time; never add durations from events), README | Docs review |

Consumer rules added to the schema doc: an event says **what** you did, never **how long**;
time comes only from entries and activity. Events with `entryIds: []` are not covered by
an approved entry, and a reader should say so instead of inventing time for them.

## 9. Decisions for you

| | Question | Proposed |
|---|---|---|
| A | Which events | **All your events on the dates**, each with `entryIds` (alternative: only those linked to approved entries) |
| B | Commit identity | **7-character SHA** (alternative: none) |
| C | Web URLs to the MR/PR/commit | **No** (they contain the GitLab host). Alternative: yes, so a ticket comment can link to it |
| D | Ticket keys | **Yes**, extracted Jira-style keys per event and per entry |
| E | Bodies (descriptions, commit bodies, comments) | **Never** in 1.2. They are only stored if you turned on "keep bodies", and they are text others may read |
| F | Default of the switch | **Off**, remembered for the next export |
| G | MCP | **Same data behind a server flag** when Stage 11 is built |
