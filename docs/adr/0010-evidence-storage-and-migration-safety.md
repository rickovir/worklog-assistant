# ADR-0010: Evidence storage and migration safety

- Status: Accepted; source attribution and source removal amended by ADR-0011
- Date: 2026-12-08

## Context

Phase 3.5 Stage 2 stores the evidence model of ADR-0008 in SQLite. Migration 0002 is the
first upgrade of a database that already holds real tracking data, so it must not lose or
change any of it, and the user must be able to go back.

## Decisions

### Migration 0002 adds tables only

- Migration 0002 creates 13 new tables, their indexes and two triggers. It does not
  `ALTER`, `DROP` or write to any of the five v1 tables (`tracking_sessions`,
  `activities`, `idle_periods`, `privacy_rules`, `settings`). Tests compare their rows and
  their `sqlite_master` SQL before and after.
- JSON Export v1.0 (ADR-0007) reads only v1 tables and is unchanged. Evidence is not
  exported in Stage 2.
- `worklog-storage` now depends on `worklog-evidence` (ADR-0008). Revisions are stored as
  the domain type's JSON and re-validated on every read, including the content hash.

### Verified backup before every upgrade

When `OpenMode::ReadWriteMigrate` opens an existing database whose `user_version` is below
the build's schema version:

1. `VACUUM INTO '<name>.pre-v<N>.bak'` writes a consistent copy, including committed WAL
   content. If that name is taken, `-2`, `-3`, … is used: a backup is never overwritten.
2. The copy is opened on its own connection, switched to `journal_mode = DELETE` (a single
   standalone file), and must pass `PRAGMA integrity_check` and have the same
   `user_version`.
3. The copy is attached and every table (v1 tables since 0002; all tables since 0003,
   ADR-0011) is compared row for row (counts plus `EXCEPT`
   both ways).
4. If any step fails, the copy is deleted and **no migration runs**; the open fails.

New databases (`user_version = 0`), current databases and `ReadOnly` opens take no backup.
Backups are not deleted automatically; the user may remove them.

**Restore:** close the app (the WAL is checkpointed and removed on a clean close), copy
`worklog.db.pre-v2.bak` over `worklog.db`, and delete any leftover `worklog.db-wal` and
`worklog.db-shm`. The next start upgrades again and writes `…pre-v2-2.bak`.

### One transaction per upgrade

All pending migrations and the `user_version` update run in one `BEGIN IMMEDIATE`
transaction (`migrate_with`). SQLite DDL is transactional, so a failure anywhere rolls
back every table, index and trigger created so far and leaves the version unchanged. The
transaction re-reads the version first, so an already-migrated database applies nothing,
and two processes starting together migrate once. A version newer than the build is
refused.

### Kinds of data, kept apart

| Kind | Tables | Rules |
|---|---|---|
| Source evidence | `evidence_items`, `evidence_revisions` | Insert-only; `BEFORE UPDATE` triggers raise. Only purges delete. |
| Sync metadata | `evidence_state`, `sync_runs`, `sync_cursors`, `clone_sightings` | Mutable; never part of a revision or its hash. |
| Interpretation | `projects`, `project_repositories`, `project_aliases` (0005), `evidence_project_overrides` | Never touches evidence; resolved when read. |
| Configuration | `evidence_sources`, `remote_repositories`, `local_clones`, `clone_remotes` | Mutable; holds credential *names*, never secrets. |

### Revisions and deduplication

Recording an item decides with `RevisionOutcome::decide` (ADR-0008) inside one
transaction:

- unknown uid → insert item and revision (`NewItem`);
- content equal to the current revision → nothing inserted (`Unchanged`);
- content equal to an older revision → that one becomes current again (`RevertedToKnown`);
- new content → new revision, made current (`NewRevision`).

`UNIQUE (evidence_id, content_hash)` backs this up. Sync state (`last_seen_at`, run,
upstream status) is updated in every case. A stored uid whose kind, provider or external
id differs is rejected: identity never changes. `evidence_state` references its current
revision through a composite foreign key, so it can only point at a revision of the same
item.

When the same content comes from a second source, no revision is added. *Amended by
ADR-0011:* which sources observed which revision is recorded in observation tables;
`evidence_revisions.source_id` (first recorder only) was removed by migration 0003.

### Repository identity

`remote_repositories` is keyed by `(host, ifnull(port, 0), path)` through a unique
expression index, because `NULL` ports would otherwise never collide. Default ports are
`NULL`; non-default ports are part of the identity (ADR-0008), so two GitLab instances on
one host never share a row. Credentials never reach storage: keys are built only from
`RemoteRepositoryKey`, which drops them.

### Privacy and retention behaviour

| Action | Effect |
|---|---|
| Exclude a remote repository | Deletes every item with a revision in it, and excludes every clone that has it as a remote (with those clones' commits). The row stays, flagged, so it is never collected again. A repository can be excluded before it is seen. |
| Forget a remote repository | Same purge, then deletes the repository row, its clones and project links. It is collected again if seen again. |
| Exclude a local clone | Deletes its sightings and every commit no longer seen in another clone. Flagged; re-discovery keeps the flag. |
| Forget a local clone | Same purge, then deletes the row. |
| Remove a source | *Amended by ADR-0011:* removes only that source's observations; evidence and revisions another source still observes are kept. |
| A new clone with an excluded remote | Excluded on insert. |

Deleting an item cascades to its revisions, state, sightings and manual override.
Excluding is the conservative choice when a clone has several remotes: one excluded
remote excludes the clone.

### Not in Stage 2

- Project exclusion, age-based retention and body expiry (`RetentionSettings`): the
  schema allows them (purges are plain deletes); the operations come with the UI stage.
- `identities`, `project_aliases` and an `evidence_links` table, listed in the Stage 2
  proposal, are not created (*`project_aliases` was added by migration 0005, ADR-0014*). Links live inside revision data, and
  `evidence_revisions.change_request_uid` indexes the one link queries need. Any of them
  can come later as migration 0003.
- No collectors, connectors, credentials, HTTP, scheduling or UI.

## Consequences

- An upgrade either completes with a verified backup next to the database, or changes
  nothing.
- Every stored revision is checked against its hash when read; a tampered or corrupt row
  surfaces as an error instead of wrong evidence.
- Backups accumulate, one per upgrade; they hold the user's tracking data and stay in the
  app data directory.
