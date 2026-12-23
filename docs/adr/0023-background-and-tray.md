# ADR-0023: Running in the background with a tray icon

- Status: Accepted. Stages 14.1 (the rules as pure code, the hint setting), 14.2 (one
  running app, the tray icon, Quit), 14.3 (hiding, the first-time message) and 14.4 (the
  paused page) implemented; 14.3 and 14.4 are still to be tried in the running app
- Date: 2026-12-22
- Builds on: ADR-0003 (concurrency), ADR-0005 (tracking semantics, unchanged), ADR-0022
  (worklogs being sent)
- Proposal: `docs/proposals/phase-7-background-tray.md` (decisions A–H approved 2026-12-21)

## Context

You want the app out of the way while it records: minimizing should remove the window and
its taskbar button, and an icon in the Windows notification area should bring it back. The
tracker already runs on its own thread and does not need the window. Until now, closing the
window ended the app and with it the session.

## Decisions

### Hiding

- Minimize and **X** both hide the window (decision A). Only **Quit** in the tray menu or the
  end of the Windows session ends the app.
- **The window hides only while a tray icon exists.** If the icon could not be created,
  minimize and X work as Windows programs normally do, so the window cannot get lost.
- Tauri has no "minimized" event. A resize event is checked against the window's state.
- Opening calls `show`, `unminimize`, `set_focus`, in this order. In tao 0.38 the opposite
  order would show the window, hide it and show it again. The three run as one piece of work
  on the main thread, and a resize event during it does not hide the window.
- Before hiding a minimized window, the app calls `minimize` on it. tao 0.38 notices only its
  own minimize button and menu. If something else minimized the window, `hide` would remove
  the minimized style, and the window would come back off the screen.
- Hiding never starts, stops or changes tracking.

### The page while hidden

- The app hides the webview after the window and shows it before the window. Hiding the window
  alone does not tell WebView2 that nobody looks.
- The page then sees the browser's own `visibilitychange` event, so Rust sends no event of its
  own. Microsoft does not document this link, so it was tried on 2026-12-22 in a small program
  with the same wry 0.58.2 and tao 0.38: hiding only the window left the page `visible`; hiding
  the webview too made it `hidden`; timers and messages went on; showing it brought back the
  event, the focus and a maximized window's size.
- While hidden, the page pauses its 30-second reloads and the reloads after each switch of
  application. When shown it reloads once, whatever changed, with today's date read again.
- Tracker events, a Jira batch, a sync and a Claude draft go on. Log to Jira keeps the date it
  was opened for, also past midnight.
- Hiding or showing the webview never stops hiding or opening the window. If WebView2 refuses,
  Tauri 2.13 logs it and reports no error, so the app cannot react to it.

### The tray

- The tracker's status is the only source of the icon, tooltip and menu. The window and the
  tray react to the same event.
- It shows whether tracking runs and since when, **never an application name or a window
  title**, not even filtered ones: it can be read by anyone who sees the screen.
- Left click opens the window, right click shows the menu: the state, Open, Start or Stop,
  Quit (decisions B, C).

### The tracker thread never waits for the main thread

Tauri's tray and menu functions, called from another thread, wait until the main thread has
run them. On exit the main thread waits for the tracker thread in `TrackerHandle::shutdown`.
A tracker listener that called them directly could therefore block both forever, and the last
session would not be saved.

- The listener only **posts** work with `AppHandle::run_on_main_thread` and returns.
- Start and Stop from the menu run on a worker thread, because they wait for the tracker and
  the database.

### Ending the app

- Quit calls `app.exit(0)`, which reaches `RunEvent::Exit` and `tracker.shutdown()`, as closing
  the window did before. A running session is marked `interrupted`; the app does not ask
  (decision H).
- At sign-out and shutdown tao turns `WM_ENDSESSION` into the same event, also for a hidden
  window. If Windows ends the process first, recovery at the next start applies (ADR-0005).
- Quit asks first while worklogs are being posted, checked or removed, because a worklog cut
  off while it is sent becomes `unknown` (ADR-0022).

### One running app

- `tauri-plugin-single-instance` 2.5, registered first, makes a second start show the running
  window and end before it opens the database (decision D).
- It is not a data safeguard. ADR-0003 is unchanged.

### Clear that it records

- After the first hide, one native message says that the app still runs and whether it is
  recording (decision E). The key `tray_hint_shown` in the `settings` table then keeps it from
  coming again. No migration.
- The key is saved only on OK. Closed with Esc or X, the message comes again after the next
  hide.
- The message has no parent window: the main window is hidden at that moment, and a parent
  could not be used while the message is open.
- Starting with Windows is not included (decision F). If it is added after packaging, it is
  off by default and never starts tracking.

## Consequences

- X no longer ends the app. Someone used to the old behaviour finds the app still running,
  which the message explains.
- Windows 11 normally puts new icons under the ^ arrow and an app cannot change that. Until
  the icon is pinned, nothing on screen shows that tracking runs.
- An installed app and `npm run tauri dev` count as the same app (until ADR-0024, which makes
  debug builds a separate app). A hidden app also locks its
  `.exe` against a new build.
- Drafts kept in memory (ADR-0022) survive hiding, not quitting.
- If another program shows the hidden window, it is empty until it is opened from the tray.
