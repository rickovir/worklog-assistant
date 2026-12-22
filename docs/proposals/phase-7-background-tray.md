# Worklog Assistant – Phase 7 Stage 14 (run in the background with a tray icon) proposal

- Status: Decisions A–H in §10 approved as recommended on 2026-12-21. Stages
  14.1 (ADR-0023, the rules as pure code, the hint setting), 14.2 (one running app, the
  tray icon and its menu, Quit), 14.3 (minimize and X hide, the first-time message) and 14.4
  (the page pauses while hidden, README, About) implemented on 2026-12-22. The list in §9 is
  still to be tried in the running app.
- Date: 2026-12-21
- Scope: minimizing hides the window (no taskbar button) while the app and tracking keep
  running; an icon in the Windows notification area ("hidden icons") brings it back.
- The next stage, an installable app, is only outlined (§12).
- ADR-0023 records the decisions. ADR-0005 (tracking semantics) does not change.

## 1. What you will see

| You do | What happens |
|---|---|
| Minimize the window | It disappears, taskbar button included. Tracking goes on if it was running |
| Click the tray icon, or choose **Open** | The window comes back as you left it, page and open dialogs included |
| Right-click the tray icon | The menu of §3 |
| Press **X** | Decision A; recommended: the same as minimize |
| Start the app again while it runs | The running window appears; no second process |
| **Quit** in the tray menu, or sign out of Windows | A running session ends and is saved, as today |

Two existing guarantees stay: tracking never starts by itself, and it never resumes after
a restart. Hiding the window neither starts nor stops anything.

## 2. What exists today

| Piece | Where | Use in Stage 14 |
|---|---|---|
| Tracker on its own thread, independent of the window | `worklog-tracker/src/runtime.rs` | Goes on while hidden, unchanged |
| `RunEvent::Exit` → `tracker.shutdown()`, which waits until the session is saved | `src-tauri/src/lib.rs` | Quit uses the same path |
| Status event on every change | `tracking://activity-changed` | Also updates the tray |
| `settings` table (key and value) | `worklog-storage` | One new key, **no migration** |
| Native dialogs | `tauri-plugin-dialog` | The first-time hint |
| `tray-icon` and `muda` crates | Tauri's own optional tray support | Turned on by a feature |

Today X closes the only window, which ends the app, and a running session is marked
*interrupted*. A second start opens a second process on the same database; ADR-0003 keeps
the data safe, but you would have two windows.

## 3. The tray icon

```
Tracking since 09:02          (grey, information only; "Not tracking" when stopped)
─────────────
Open Worklog Assistant
Stop tracking                 ("Start tracking" when stopped)
─────────────
Quit
```

- **Left click** opens the window. **Right click** shows the menu.
- **Two icons**: with a coloured dot while tracking, plain when stopped.
- **Tooltip**: "Worklog Assistant – tracking since 09:02" or "Worklog Assistant – not
  tracking". The tray never shows an application name or window title.
- **In sync:** the tracker's status is the only source. The window and the tray both react
  to the same change, so Start in one shows in the other.
- **Errors:** if Start or Stop from the tray fails, the window opens with the message.
- If Windows Explorer restarts, the `tray-icon` crate puts the icon back by itself.

Windows 11 normally puts a new icon under the **^** arrow. An app cannot pin it; you can
drag it to the taskbar. The first-time hint says so.

## 4. Hiding and showing

Tauri has no "minimized" event. On a resize event the app asks whether the window is
minimized, and if so hides it. This covers the minimize button, the taskbar button and
Win+M.

| Concern | Approach |
|---|---|
| Lost window | The window is hidden only if the tray icon was created. Otherwise minimize and X work as today |
| Flicker when opening | `show`, then `unminimize`, then `set_focus`. Tauri's own example unminimizes first; reading the window library, that order would show the window, hide it and show it again |
| Animation when hiding | Windows plays its minimize animation toward the taskbar, then the button goes |
| Maximized window | Comes back maximized |
| **Win+D** (show desktop) | May count as minimizing: the window would go to the tray and a second Win+D would not bring it back. To be tried by hand |

Drafts in the **Log to Jira** dialog live in memory and survive hiding, not quitting.

### While hidden

The page reloads today's totals every 30 seconds and again after **every switch of
application**. That is wasted work when nobody looks, so:

- the app marks the webview as hidden too. `window.hide()` alone does not tell WebView2;
- the page pauses these reloads while hidden and reloads once when shown, including the date
  if midnight has passed;
- start, stop and error messages are still received, and a running Jira batch, sync or
  Claude draft goes on.

The fallback, a small event from Rust on hide and show, was not needed: a trial with the same
library versions showed that the browser's visibility event follows the webview (ADR-0023).

## 5. Ending the app

| How | What happens to a running session |
|---|---|
| Quit in the tray menu | `app.exit(0)` → `RunEvent::Exit` → saved, marked *interrupted*. The same path as closing the window today |
| Sign-out, restart, shutdown | Windows sends `WM_ENDSESSION`, also to hidden windows. Tauri's window library (tao 0.38) turns it into the same `RunEvent::Exit` before the process ends. Read in its source; to be tried by hand |
| Task Manager, power loss | As today: recovered at the next start, losing at most about 30 seconds |

- Windows gives a program only a few seconds at shutdown. Normally saving takes
  milliseconds. If the database stays locked for longer, the recovery of the last row
  applies.
- **Quit while worklogs are being posted, checked or removed:** a worklog cut off while
  being sent becomes `unknown` (ADR-0022), and with the window hidden you may not know one is
  running. Quit then opens the window and asks first. Sign-out does not ask.

### A trap to avoid

Tauri's tray functions wait for the main thread, and on exit the main thread waits for the
tracker. If the tracker updated the tray directly, **both could wait forever and the last
session would not be saved**. So the tracker only *posts* tray updates without waiting, and
Start and Stop from the menu run on a worker thread. This goes in the ADR and the code
comments.

## 6. One running app

`tauri-plugin-single-instance` 2.5.5, registered first. A second start passes a message to
the first and ends before it opens the database, so recovery never runs twice. It also
hands over the right to come to the front, so the window really appears.

- It is a convenience, not data protection. ADR-0003 stays as it is, and `worklog-mcp.exe` is
  not affected.
- **For development:** `npm run tauri dev` and an installed app count as the same app. Quit
  the tray one first. A hidden app also locks its `.exe`, so `cargo build` fails until you
  quit it.

Writing this ourselves would need about 100 lines of unsafe Win32 code, so I prefer the
official plugin.

## 7. Staying clear that recording continues

Hiding a program that records activity must not make the recording a surprise.

- **Once, after the first hide**, a native message says, while tracking: "Worklog Assistant
  is still running and still recording. Click its icon near the clock to open it, under ^ if
  you do not see it. Choose Quit in its menu to end it." When not tracking it says "still
  running. It is not recording."
- After you press OK, the key `tray_hint_shown` is saved, and it does not come again.
- The icon, tooltip and first menu line always show the state.
- Settings → About gets a sentence about this.
- What is recorded does not change: same privacy rules, idle and lock handling.

A Windows notification was considered instead. It needs another plugin, depends on an
installed app for its name and icon, and Focus mode can hide it.

**Limit:** while the icon sits under ^, nothing on screen shows that tracking runs, until you
open that list or pin the icon.

## 8. Dependencies and structure

| Change | Why |
|---|---|
| `tauri` feature `tray-icon` | Tray and menu. Its crates are already in `Cargo.lock` |
| `tauri-plugin-single-instance = "2.5"` | §6. Version 3 is only an alpha, so it is not used |

No npm package and no new webview permission: everything is called from Rust.

```
apps/desktop/src-tauri/src/tray.rs         NEW  icon, menu, clicks, posting updates
apps/desktop/src-tauri/src/tray_state.rs   NEW  status → text, icon, menu label (pure)
apps/desktop/src-tauri/src/hiding.rs       NEW  when the window hides (pure)
apps/desktop/src-tauri/src/window.rs       NEW  hide, show, first-time hint
apps/desktop/src-tauri/icons/tray/         NEW  tracking and stopped icons
apps/desktop/src-tauri/src/lib.rs          plugin, window events, setup order, quit
crates/worklog-storage                     + tray_hint_shown
apps/desktop/src/hooks/useWindowVisible.ts NEW  whether the page can be seen; the hooks that
                                           reload pause and refresh by it
docs/adr/0023-background-and-tray.md       NEW
```

**Icons:** the app still uses the default Tauri logo. For the tray I would draw a simple
clock, like the one in the sidebar. The full application icon belongs to packaging
(decision G).

## 9. Testing

| Area | Automatic tests |
|---|---|
| Tray state | Text, icon and label for stopped, tracking and idle; an application name or title never appears |
| Hide decision | Minimize, X, no tray icon, already hidden, quitting |
| Hint | Shown once; the key is kept and does not touch other settings |
| Shutdown | A listener that posts to a blocked main thread does not stop `shutdown()` from saving the session |
| Quit guard | Asks only while posting, checking or removing |

The frontend has no test runner, so the pause and refresh are checked with the type check, the
build and the development mock in a browser.

**Not covered by automatic tests:** the real icon, taskbar, focus, Win+D, a second start and
sign-out. These need the real app, which uses your database, so I will not run it without
asking you. You get this list:

1. Start tracking, minimize: no taskbar button, the hint appears, the icon shows the dot.
2. Work in two other programs for a few minutes, click the icon: the window opens in front
   without flicker, and Today shows that time.
3. The same from a maximized window, with Win+M, and with Win+D twice.
4. Press X: as decided in A.
5. Stop and start from the tray; the window agrees, and the other way round.
6. Start the app a second time: the first window appears, one process in Task Manager.
7. Quit while tracking, start again: the session is there, marked interrupted, with no
   "closed unexpectedly" notice.
8. Sign out of Windows while tracking and hidden, sign in, start: the same as 7.
9. Leave it hidden past midnight: Today shows the new date.

## 10. Decisions

All eight were approved as recommended on 2026-12-21.

| | Question | Recommended | Alternative |
|---|---|---|---|
| A | What **X** does | **Hides, like minimize.** Closing the window out of habit would otherwise end your recording. Quit is in the tray menu | Quits as today: simple, and minimize already hides. Or a setting to choose |
| B | Tray click | **Left opens the window, right shows the menu** | Both show the menu |
| C | Start/Stop in the tray menu | **Yes** | Only Open and Quit |
| D | Second start | **Shows the running window**, with the new plugin of §6 | Leave as today |
| E | First-time hint | **One native message**, once | A note on the Settings page only |
| F | Start with Windows | **Not now.** It writes the program's path to the registry, so it makes sense only once installed. Later as a switch, off by default, opening hidden and **not** tracking | Add it in this stage |
| G | Tray icon | **A simple clock in two states now**; the full app icon with packaging | Keep the Tauri logo, with a dot |
| H | Quit while tracking | **No question**; the session is saved and marked *interrupted*, as today | Ask each time |

D adds one dependency and the `tray-icon` feature is needed in any case; approving D and
this proposal approves both.

## 11. Steps

Each step ends with `cargo fmt --check`, clippy with `-D warnings`, `cargo test --workspace`
and `npm run build`. Each is committed after your go-ahead.

| # | Step | Done when |
|---|---|---|
| 14.1 | ADR-0023; `tray_state.rs`, the hide decision, the hint key (pure code and storage) | Tests pass; the app behaves as before |
| 14.2 | Single instance; tray icon, menu and sync; Quit and its guard | The icon works; minimize and X still as before |
| 14.3 | Minimize (and X, per A) hides; opening; the hint | **You try items 1–8 of §9** |
| 14.4 | Pause while hidden, refresh on show; README, About text, status here | Item 9; documents reviewed |

The tray comes before hiding, so no version can hide a window it cannot bring back.

## 12. The stage after this: an installable app (outline)

| Topic | First thought |
|---|---|
| Installer | NSIS `setup.exe` only; today's `targets: all` also builds an MSI, which brings nothing extra here |
| Per user or per machine | Per user: Tauri's default, in `%LOCALAPPDATA%`, no administrator rights |
| WebView2 | Part of Windows 11; let the installer fetch it when missing |
| Signing | Unsigned works on your own PC with a SmartScreen warning. A certificate costs money; needed only to share the app |
| Upgrades | Install over the old version. The app now stays in the tray, so the installer must end it cleanly, with the session saved |
| Database | It stays in `%APPDATA%`, shared by the installed and development versions. Migrations go forward only, so an older build cannot open it afterwards: back it up before migrating. Uninstalling must not delete it |
| Icon and version | Replace the Tauri logo; one source for the version, now kept in several files |
| `worklog-mcp.exe` | Ship it in the same installer: it refuses a database newer than itself, so both should be updated together. A client that runs it locks the file during an upgrade |
| Start with Windows | Decision F, as a switch in Settings |
| Giving it to others | Needs another look at Claude's terms (Phase 6 §3) |

Stage 11.5 (documentation for the MCP server and your own trial) stays open.

## Risks

| Risk | Mitigation |
|---|---|
| You forget that it records | §7: hint, icon, tooltip, menu line |
| Waiting forever on exit loses the last seconds | The rule in §5, with a test |
| The window cannot be brought back | Tray created first; without it nothing hides; a second start opens the window too |
| Win+D hides it to the tray | Tried in 14.3. If it annoys you, the fallback is to hide only on the minimize button, which needs extra Win32 code |
| The webview is blank for a moment when opening | The webview is made visible before the window. To be looked at by hand |
| Windows ends the app early at shutdown | Recovery at the next start, as today |

## Out of scope

Starting tracking automatically, notifications and reminders, a small floating window,
global shortcuts, remembering the window's size and position, macOS and Linux.
