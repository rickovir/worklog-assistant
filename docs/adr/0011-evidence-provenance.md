# ADR-0011: Evidence provenance

- Status: Accepted
- Date: 2026-12-08
- Amends: ADR-0010 (source removal)

## Context

ADR-0010 credited each revision to the one source that recorded its content first
(`evidence_revisions.source_id`). With several sources observing the same evidence —
local Git and GitHub both seeing a commit, or two accounts seeing one pull request —
removing that first source deleted evidence another source still observed. That is not
acceptable for multi-provider collection.

## Decisions

### Observations, not recorders

Provenance is recorded explicitly, separately from the evidence itself:

| Table | One row per | Meaning |
|---|---|---|
| `evidence_observations` | item × source | What this source currently observes: the revision, first/last seen, last run, and where it saw it (the provider repository; `NULL` for local Git, whose locations are `clone_sightings`). |
| `revision_observations` | revision × source | This source has observed this revision, with first/last seen. Keeps the full history of who saw which version. |

- One `EvidenceItem` can have observations from any number of independent sources.
- Identical content is still **one shared revision** (`UNIQUE (evidence_id, content_hash)`),
  whichever source sends it. A second source adds only observation rows.
- Different sources may observe different revisions of the same item at the same time.
- An observation's revision must be a revision of the same item (composite foreign key).
- Both tables are sync metadata: mutable, never part of a revision or its hash.
- `evidence_state` keeps the item-level view: the current revision is the one most
  recently observed by any source.

### Which source may record what

- `record_evidence` (provider items): the source's provider must be the item's provider.
- `record_commit` (with a clone sighting): local Git only. There is at most one local Git
  source (`ux_evidence_sources_local_git`), so clone sightings are its observations.
- `record_hosted_commit` (new): GitHub or GitLab reporting a commit in a repository, for
  example a pull request's commit. It is the same item, and the same revision when the
  content matches, as the commit local Git sees.

### Removing a source

1. Its `evidence_observations` and `revision_observations` are deleted; for local Git,
   all clone sightings too. Sync runs and cursors go with the source.
2. Items no remaining source observes are deleted (cascading to revisions, state,
   sightings and manual overrides). This is the source-removal behaviour agreed in
   ADR-0010, now applied per observation.
3. For items still observed, revisions no remaining source ever observed are deleted;
   revisions any remaining source observed are kept, so history stays intact.
4. The item's state moves to its most recent remaining observation (revision, last seen,
   last run).

Re-syncing afterwards from any source finds the existing item and revision: no duplicates.

### Exclusion

Privacy exclusion (ADR-0010) is stronger than source removal and is unchanged in spirit:

- Excluding or forgetting a repository deletes every item stored **or observed** in it,
  whichever source saw it.
- Excluding or forgetting a clone removes that clone's sightings; commits no longer seen
  in any clone lose their local Git observation, and are deleted only if no other source
  observes them. Excluding a clone does not hide a commit GitHub reports from a
  repository that is not excluded; exclude the repository for that.

### Migration 0003

Migration 0002 is not edited. Migration 0003, in the same single transaction as every
upgrade (ADR-0010), with a verified backup taken first:

1. copies provenance out of 0002 data: every revision → a `revision_observations` row for
   its recorder; every item's current revision → an `evidence_observations` row for that
   revision's recorder;
2. rebuilds `evidence_revisions` without `source_id` (ids, rows, indexes and the
   append-only trigger are kept). `evidence_state`, the only table referencing it, is set
   aside and restored around the rebuild so no row is ever orphaned;
3. creates the two observation tables and the one-local-Git index.

The v1 tables are not touched. The verified backup now compares **every** table row for
row, not only the v1 tables, so evidence is protected by the backup too.

### Backup verification is fault-tested

`SqliteStore::open` passes a no-op hook between writing the backup and verifying it;
tests use it to remove a row, change a row, change the schema version, corrupt a page,
or delete the copy. Each time the open fails, the rejected copy and its side files are
removed, no migration starts, and the database file is byte-for-byte unchanged.

## Consequences

- Removing a source never deletes evidence or revisions another source still observes.
- Provenance answers "who saw this, and which version" per item and per revision.
- Upstream status (`present` / `not_seen_since`) is still per item: any source seeing it
  again marks it present. Per-source upstream status can come with the connectors if
  needed.
- A 0002 database's history attributes each revision only to its first recorder, because
  that is all 0002 stored.
