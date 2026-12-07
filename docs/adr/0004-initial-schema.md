# ADR-0004: Initial schema (migration 0001)

- Status: Accepted
- Date: 2026-12-07

## Context

No earlier database design was available in the repository; this schema was proposed in
the Phase 1 proposal (revision 2) and approved. `activities` and `idle_periods` stay
separate tables.

## Decision

All timestamps are UTC milliseconds since the Unix epoch in `INTEGER` columns. Ids are
`INTEGER PRIMARY KEY` row ids, wrapped in newtypes in Rust (`SessionId`, `ActivityId`, ...).

| Table | Purpose | Key constraints |
|---|---|---|
| `tracking_sessions` | Explicit sessions | status ∈ active/stopped/interrupted; `ended_at` NULL iff active; one active row (partial unique index) |
| `activities` | Same app + title spans | `ended_at ≥ started_at`; title only when `title_state = 'full'`; excluded rows carry no identity |
| `idle_periods` | Idle spans | reason ∈ inactivity/locked; `ended_at ≥ started_at` |
| `privacy_rules` | Privacy rules | non-blank pattern; enumerated kind/action |
| `settings` | Key/value settings (`title_mode`) | `WITHOUT ROWID` |

Indexes: `activities(session_id, started_at)`, `idle_periods(session_id, started_at)`.

Open segments have `ended_at` set to the last checkpoint rather than NULL. Extending and
closing are the same operation, and after a crash every row already has a valid end.

Within one session, activities and idle periods never overlap (guaranteed by the tracker
and asserted in its tests).

## Consequences

- Future schema changes get a new ADR and an appended migration; released migrations are
  never edited.
