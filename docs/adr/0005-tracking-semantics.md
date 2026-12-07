# ADR-0005: Tracking semantics and Windows monitoring

- Status: Accepted
- Date: 2026-12-07

## Session lifecycle

- Tracking starts **only** from an explicit `start_tracking` command
  (`TrackerHandle::start`). The tracker thread is spawned stopped and does not sample
  the OS while no session is running.
- `stop_tracking` ends the session as `stopped`.
- Application exit while tracking ends the session as `interrupted`.
- A crash leaves the session `active`. At the next startup (and before every start),
  sessions whose heartbeat is older than 90 s are marked `interrupted`, ending at their
  last heartbeat. They are **never resumed**; the UI shows a one-time notice.

## Aggregation (`worklog-tracker::Engine`)

- Default polling interval 2 s, idle threshold 5 min, checkpoint interval 30 s.
- Each observation is privacy-filtered first (ADR-0002). Consecutive observations with
  equal filtered details extend one activity. Polls are never stored individually.
- Transitions (app/title change, idle, lock, gap) are written immediately in one
  transaction. The open segment's `ended_at` and the session heartbeat are otherwise
  checkpointed every 30 s, so a crash loses at most ~30 s.
- No foreground window (desktop focused, window transition): the open segment continues.

## Idle, lock and sleep

| Situation | Result |
|---|---|
| `now − last_input ≥ 5 min` | Activity ends at `last_input`; `idle_periods(reason = inactivity)` starts there. Never before the open segment's start or the end of the last gap; an activity that would shrink to zero is deleted. |
| Input after inactivity | Idle period ends, and the next activity starts, at the first new input. |
| Workstation locked | Open segment ends; `idle_periods(reason = locked)` starts at the first observation that sees the lock. Lock wins over inactivity, so a long lock stays one period. |
| Unlocked but still inactive | The locked period stays intact; inactivity starts when the lock ended. |
| Gap > `max(3 × poll, 10 s)` (sleep/hibernate) | Open segment ends at the last observation before the gap. **Nothing is recorded for the gap**; the next observation opens a new segment. |
| Clock jumps backwards | Open segment ends at the last observation; samples are dropped until the clock passes it again, so segments never overlap. |

Within one session activities and idle periods never overlap (asserted by
`engine_scenarios.rs`).

The privacy policy is reloaded every 30 s, independent of checkpoints, so rule changes
reach a running session even when windows switch often.

## Database errors

`SQLITE_BUSY` after retries keeps in-memory state; the change is written on a later tick.
If the session is no longer `active` in the database (closed by another instance), the
engine stops and emits `tracking://session-lost`.

## Windows monitoring (`worklog-windows-monitor`)

- Foreground: `GetForegroundWindow`, `GetWindowThreadProcessId`, `GetWindowTextW`
  (titles truncated at 2048 UTF-16 units).
- Process: `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)` +
  `QueryFullProcessImageNameW`. On failure (protected/elevated/exited process) the pid
  and title are kept and name/path stay empty.
- Idle: `GetLastInputInfo` + `GetTickCount`, using wrapping subtraction across the 49.7-day
  tick wrap. Only the time of the last input is read, never its content.
- Lock: `WTSQuerySessionInformationW(WTSSessionInfoEx)` session flags, polled; no window
  messages or hooks.
- No keyboard hooks, clipboard access or screen capture anywhere in the codebase.

**Known limitation:** Microsoft Store (UWP) apps are hosted by `ApplicationFrameHost.exe`,
which is what Phase 1 records for them. Resolving the hosted app is deferred.
