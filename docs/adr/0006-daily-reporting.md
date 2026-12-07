# ADR-0006: Daily reporting and day boundaries

- Status: Accepted
- Date: 2026-12-07

## Context

Phase 2 adds a daily dashboard: totals, time per application, active/idle distribution
and a timeline per session. Storage is in UTC milliseconds; people think in local days.

## Decisions

### Day boundary

- A day is the user's **local calendar day**, using the OS time zone (`chrono::Local`).
  The backend turns a `YYYY-MM-DD` date into a UTC window with
  `worklog_core::local_day_bounds`; the frontend never computes UTC boundaries.
- The window is `[first local instant of the date, first local instant of the next date)`.
  DST days are therefore 23 or 25 hours. A skipped local midnight starts the day at the
  first valid local time; a repeated one uses the earlier occurrence.
- The time zone is read again on every request. Stored data never changes.

### Aggregation

- All aggregation is in Rust (`worklog_core::reporting`), on rows read through
  `worklog-storage`, which re-applies the current privacy policy. It cannot be a SQL
  `GROUP BY`: a rule added later must hide rows before they are counted.
- Sessions and segments are clipped to the day; sessions crossing midnight are split.
- Active = clipped activities; idle = clipped idle periods (split into inactivity and
  locked); tracked = active + idle. Unrecorded gaps (sleep) are shown but never counted.
- Excluded activities count as active time under one anonymous "excluded" bucket.
  Activities without a process name go under "unknown". Applications group by
  case-insensitive process name.
- A gap row appears where neighbouring segments, or a segment and the session edge, are
  further apart than the tracker's gap threshold (`max(3 × poll, 10 s)`).

### Consistency and live data

- `SqliteStore::day_records` reads sessions, activities and idle periods in one read
  transaction, so totals come from one snapshot while the tracker (or another process)
  writes.
- The running session's open segment is persisted only every 30 s. For the session this
  process is tracking, the command extends that segment and the session end to "now" for
  display only. Nothing is written. Sessions running in another process are shown up to
  their last heartbeat.

## Consequences

- One command (`get_daily_dashboard`) returns everything the page needs; the future MCP
  server can reuse the same functions.
- No schema change. Range queries use the existing `(session_id, started_at)` indexes
  after selecting the day's sessions.
- `chrono-tz` is a dev-dependency only, to test DST days.
