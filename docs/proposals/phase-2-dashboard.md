# Worklog Assistant – Phase 2 (Dashboard) proposal

- Status: Approved with defaults A–F; implemented
- Date: 2026-12-07
- Scope: turn the Phase 1 validation UI into a daily activity dashboard. No Jira, MCP,
  JSON export or AI worklog features. The Phase 1 tracking engine and schema stay as
  they are.

## 1. What's there today

**Frontend**

- `apps/desktop/src/App.tsx` (346 lines) holds everything: a start/stop button, the
  current activity, a list of sessions, the timeline for one session, and the privacy
  panel.
- `apps/desktop/src/api.ts` wraps every backend call with types.
- The only dependencies are React 19, `@tauri-apps/api` and Tailwind 4. There's no
  router, chart library or test framework.

**Backend**

- 11 commands exist. The UI reads data through `list_sessions` and
  `get_session_timeline(sessionId)`, both of which work per session.
- The storage layer has per-session queries only: `recent_sessions`, `session`,
  `activities` (with privacy re-applied on read) and `idle_periods`. Nothing queries by
  date range.
- chrono's `clock` feature is already on, so the backend can read the OS timezone.

**Data volume:** a real session produced about 200 activity rows per hour of tracking,
so roughly 1,600 rows for a full day and about 400,000 a year.

## 2. Layout and component structure

```
┌──────────────────────────────────────────────────────────────────────┐
│ Worklog Assistant          ● Tracking since 09:12     [Stop tracking] │  Header
├──────────────────────────────────────────────────────────────────────┤
│ ⚠ Interrupted-session notice / error banner (dismissible)             │  Notices
├──────────────────────────────────────────────────────────────────────┤
│ ◀  Mon, 7 Dec 2026  ▶   [Today]   [📅 date input]                     │  DateNavigator
├────────────┬────────────┬────────────┬───────────────────────────────┤
│ Tracked    │ Active     │ Idle       │ Sessions                      │  SummaryCards
│ 6h 12m     │ 5h 40m     │ 32m        │ 3 (1 interrupted)             │
├────────────┴────────────┴────────────┴───────────────────────────────┤
│ ███████████████████████████████████░░░░▒▒  active / no input / locked │  Distribution
├──────────────────────────────┬───────────────────────────────────────┤
│ Applications                 │ Timeline                              │
│ Code.exe     2h 10m ████ 38% │ ── Session 09:12–12:30 · stopped ──── │
│ chrome.exe   1h 45m ███  31% │ 09:12–09:40  28m  Code.exe  main.rs   │
│ Slack.exe      40m █     12% │ 09:40–09:46   6m  Idle · locked       │
│ Excluded apps  12m ▏      4% │ ┄┄ 12:30–13:05 not recorded (sleep) ┄┄ │
│ [show all]                   │ ── Session 13:05– · tracking ●  ───── │
├──────────────────────────────┴───────────────────────────────────────┤
│ ▸ Privacy settings (collapsed; the existing panel)                    │
└──────────────────────────────────────────────────────────────────────┘
```

```
src/
  api.ts                  + dashboard types and getDailyDashboard()
  lib/format.ts           duration, local time, local date ("YYYY-MM-DD") helpers
  hooks/useTracker.ts     status, start/stop, tracker events
  hooks/useDashboard.ts   loads one date; refreshes on events and every 30 s when the date is today
  components/
    Header.tsx            title, tracking badge, Start/Stop
    Notices.tsx           recovered-session notice, errors, session lost
    DateNavigator.tsx     previous / next / today / native <input type="date">; can't go past today
    SummaryCards.tsx
    Distribution.tsx      stacked bar, plain CSS
    AppUsage.tsx          top 8 apps with bars and share; "show all"
    Timeline.tsx          SessionBlock → TimelineRow / GapRow; sessions collapsible
    EmptyState.tsx, LoadingState.tsx
    PrivacyPanel.tsx      moved out of App.tsx unchanged
  App.tsx                 just puts the pieces together
```

No new frontend dependencies. Bars are plain divs with Tailwind, and the date picker is
the browser's own `<input type="date">`.

## 3. Backend queries and commands

### Storage layer (`worklog-storage`)

New read methods only, with no schema change and no migration:

| Method | SQL strategy |
|---|---|
| `sessions_overlapping(start, end)` | `started_at < end AND coalesce(ended_at, last_heartbeat_at) > start`. The sessions table is small. |
| `activities_for_sessions(ids, start, end)` | `session_id IN (…) AND started_at < end AND ended_at > start`. Uses the existing `(session_id, started_at)` index, with privacy re-applied on read as today. |
| `idle_periods_for_sessions(ids, start, end)` | Same pattern. |
| `day_records(start, end)` | All three in one short read transaction, so the numbers come from one consistent snapshot even while the tracker or another process is writing. |

### Core (`worklog-core`)

A new `reporting` module of pure functions, unit-tested without SQLite:

- `local_day_bounds(date, tz)`: the UTC start and end of a local calendar day.
- `build_daily_dashboard(window, records, now, live)`: produces the dashboard data
  described in §4.

The future MCP server can reuse both.

### Desktop

One new command, `get_daily_dashboard(date: "YYYY-MM-DD")`, returning everything the
page needs in a single call:

```ts
DailyDashboard {
  date, dayStart, dayEnd, generatedAt,
  summary:  { trackedMs, activeMs, idleMs, inactivityMs, lockedMs, sessionCount, interruptedCount },
  apps:     [{ key, name, executablePath | null, activeMs, share, activityCount }],
  sessions: [{ session, clippedStart, clippedEnd, entries: TimelineEntry[] }],
}
TimelineEntry = activity | idle | gap   // gap = unrecorded time such as sleep
```

The existing commands stay. The Phase 1 session list and timeline are replaced in the UI
by this view.

## 4. How the numbers are calculated

All aggregation happens in Rust (core), on rows that have already had privacy
re-applied. That's why it can't be a SQL `GROUP BY`: a later "title contains → exclude"
rule has to hide rows before they're counted.

1. **Clipping:** every session, activity and idle period is trimmed to the day window,
   so one that crosses midnight is split across both days.
2. **Active time:** the total of clipped activities. Excluded activities still count,
   because the user was working, but only as an anonymous "Excluded apps" bucket.
3. **Idle time:** the total of clipped idle periods, split into no input and locked.
4. **Tracked time:** active plus idle. Unrecorded gaps (sleep) are never counted.
5. **Sessions:** sessions that overlap the day, with interrupted ones counted separately.
6. **Per application:** activities are grouped by process name, ignoring case.
   - The display name is the most common spelling.
   - Rows with no name (pid only) go under "Unknown app", and excluded rows under
     "Excluded apps".
   - Share is the app's time divided by active time. Activity count is the number of
     separate stretches.
   - The list is sorted by time, and the top 8 are shown first.
7. **Gaps in the timeline:** a gap row is shown where two neighbouring segments in a
   session are more than 10 seconds apart (the tracker's gap threshold). Since Phase 1
   never leaves gaps otherwise, these are the intentional sleep gaps.
8. **Live tail:** a running session's open segment is only saved every 30 seconds, so the
   database can lag by up to 30 seconds. For the session this app is tracking, the
   command extends the last segment to "now" for display only, so today's totals tick up
   live. Nothing is written.

## 5. Timezone and day boundaries

- **What a "day" is:** the user's local calendar day, using the OS timezone through
  `chrono::Local`. Storage stays in UTC.
- **Who decides the day:** the backend, from a `YYYY-MM-DD` date. The frontend only sends
  dates and formats times for display. This keeps the definition of "a day" in one tested
  place, which the MCP server will need later.
- **Daylight-saving days:** day length comes from real midnights, so those days are 23 or
  25 hours. If local midnight doesn't exist (a DST jump at midnight), the day starts at
  the first valid local time; if it occurs twice, the earliest is used.
- **Today and navigation:** the frontend computes today's date from local time, and you
  can't navigate into the future. At midnight, an open "Today" view moves to the new day
  on its next refresh.
- **Timezone changes:** both sides read the OS timezone again on each request, and stored
  data never changes.
- **Tests:** fixed-offset timezones cover normal days in unit tests. DST days are tested
  with `chrono-tz`, added as a test-only dependency (decision F).

## 6. Incremental plan

Each step ends with `cargo fmt`, `check`, `clippy` and tests, plus `npm run build` where
it applies, and a report of changed files.

| # | Step | Tests |
|---|---|---|
| 1 | Core `reporting`: day bounds, clipping, summary, app usage, timeline with gaps, live tail. ADR-0006 (reporting and timezones). | Unit tests: crossing midnight, DST, excluded and unknown buckets, gaps, live tail, empty day |
| 2 | Storage range queries plus `day_records` in one read transaction | Range and clipping queries, privacy on read, index used (`EXPLAIN QUERY PLAN`) |
| 3 | `get_daily_dashboard` command (date validation, live tail from tracker status) | Date parsing and error kinds |
| 4 | Split the frontend into the structure above with **no behaviour change** (start/stop, notices, privacy panel) | `npm run build`, manual check |
| 5 | Dashboard: date navigation, summary cards, distribution, app usage, timeline with session boundaries and gaps | `npm run build` |
| 6 | Screen states: loading, error with retry, no activity yet, tracking vs stopped, interrupted badges and notice, live refresh | Manual run against the real database |
| 7 | Final check: everything above, update README and DATABASE.md (only for new queries; the schema is unchanged) | Full report |

## 7. Decisions needed

Defaults apply unless changed:

| | Decision | Default |
|---|---|---|
| A | Day boundary | Local OS day; sessions crossing midnight are split |
| B | Excluded activities | Counted in active time as one anonymous "Excluded apps" bucket |
| C | Live tail for the running session | Yes, for display only, never written |
| D | Hour-by-hour active/idle strip | **No.** The distribution bar and timeline cover the requirement. It's a cheap add-on later if wanted. |
| E | Frontend tests | None; the logic stays in tested Rust. Adding Vitest would be the alternative. |
| F | `chrono-tz` for DST tests | Yes, as a test-only (dev) dependency |
