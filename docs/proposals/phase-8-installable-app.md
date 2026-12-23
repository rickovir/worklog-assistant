# Worklog Assistant – Phase 8 Stage 15 (an installable app) proposal

- Status: Decisions A–L in §13 approved on 2026-12-22 (H: the "work blocks" icon). 15.1 and
  15.2 are implemented and wait for your trial; 15.3 to 15.5 are not started.
- Date: 2026-12-22
- Scope: one `setup.exe` that installs, upgrades and removes the app and `worklog-mcp.exe` on
  your own PC, and a switch to start the app with Windows.
- Replaces the outline in §12 of `phase-7-background-tray.md`.
- ADR-0024 records the decisions and how 15.1 works. ADR-0003 (concurrency), ADR-0005 (tracking semantics)
  and ADR-0010 (migration safety) do not change.

## 1. What you will see

| You do | What happens |
|---|---|
| Run the setup file | The app is installed for your Windows user, without administrator rights, with a Start menu entry |
| Start it the first time | Your existing history is there: it uses the same database as today |
| Run a newer setup while the app is in the tray | The app closes, a running session is saved, the new version is installed |
| Uninstall it | The program goes, your data stays, unless you ask for its deletion and confirm it |
| Turn on **Start with Windows** in Settings | The app starts in the tray when you sign in, **not tracking** |
| Run `npm run tauri dev` | Decision D; recommended: a separate app with its own data |

Tracking still never starts by itself and never resumes after a restart.

## 2. What exists today

Checked in the repository on 2026-12-22 (`899f181`).

| Topic | Today | For Stage 15 |
|---|---|---|
| Bundling | On, with `targets: "all"`: on Windows an MSI and an NSIS installer | NSIS only (A) |
| Release build | No console window. Logs go only to standard output | A failed start would be invisible (§7) |
| Ending the app | `RunEvent::Exit` waits until the tracker has saved | An upgrade can use the same path (§4) |
| Backup before migrating | **Already done:** a verified copy, `worklog.db.pre-v<N>.bak`; if it fails, nothing is migrated (ADR-0010) | Nothing to build. The outline in Phase 7 listed it as open |
| Newer database | Every older build refuses it | Needs a readable message (§7) |
| Version | `0.1.0` in `Cargo.toml` (all crates), `tauri.conf.json` and `package.json` with its lock file. About shows the one from `package.json` | One source (G) |
| Icon | Tauri's logo; own clock icons for the tray only | §9 |
| `worklog-mcp.exe` | Built separately, not shipped | §8 |

## 3. The installer

**NSIS, for the current user (A).** This is Tauri's default mode: it needs no administrator
rights and installs to `%LOCALAPPDATA%\Worklog Assistant`.

| Alternative | Why not |
|---|---|
| NSIS per machine, or both | Asks for administrator rights at each upgrade; you are the only user |
| MSI | A second installer to test, with no benefit here |
| MSIX or the Store | Tauri's Windows bundler offers only `msi` and `nsis`; the Store needs signing |
| Portable `.exe` | No Start menu entry and no clean upgrade |

- **WebView2:** keep the default. The installer downloads Microsoft's setup only if WebView2 is
  missing. Your PC has version 159, so nothing is downloaded.
- **Names are final after the first install.** The product name is the folder, the shortcut, the
  uninstall entry and the startup entry. The publisher is part of the registry key that stores the
  install folder. Unset, the publisher would be "worklogassistant" (C).
- **Building:** the first bundle makes the Tauri CLI download NSIS 3.13 and a helper library
  from GitHub, checked against fixed hashes. I will ask before that build.

### Signing (B)

Unsigned works on your own PC. Windows SmartScreen can warn when the file was downloaded with a
browser; a file built on the same PC does not have that mark, so I expect no warning. To be tried.

- A certificate would not end the warnings at once. Tauri's documentation says that since 2024
  even EV certificates have to build reputation first.
- **Smart App Control** would block an unsigned app with no exception for a single app. It is off
  on your PC. If it is ever turned on, the app stops working until it is signed.

## 4. Upgrading while the app runs

The outline assumed that the installer needs our help to close the app cleanly. Reading the source
of the installed versions shows that it does not:

1. Tauri CLI 2.13 finds the app through the Windows **Restart Manager**, by the path of the
   installed `.exe`, and asks it to close the app.
2. Microsoft documents that the Restart Manager sends `WM_QUERYENDSESSION` and `WM_ENDSESSION`,
   the messages of a sign-out, and ends a program by force only if it does not close within 30
   seconds.
3. tao 0.38 turns `WM_ENDSESSION` into `RunEvent::Exit`. Its comments name the Restart Manager.
4. Our `RunEvent::Exit` saves the session, which is marked *interrupted* as with Quit.

So no new code is needed, but **this must be tried** before you rely on it. If it fails, recovery
at the next start loses at most about 30 seconds, as after a crash.

- The installer's text is blunt: "Worklog Assistant is running! Click OK to kill it". OK is safe.
- **The Quit question is skipped.** If a worklog is being sent to Jira at that moment, it becomes
  `unknown` and **Check in Jira** settles it (ADR-0022). Do not upgrade during a batch.
- Tracking does not resume after the upgrade.

### The recommended way to upgrade (E)

The normal installer window preselects **"Uninstall before installing"**. That runs the old
uninstaller, which shows its "Delete the application data" box and removes the Start with Windows
entry. Two ways avoid it:

| Way | Effect |
|---|---|
| `setup.exe /P /UPDATE /R` | Shows only progress, does not uninstall, keeps shortcuts and Start with Windows, then starts the app. It closes a running app **without asking** |
| The normal window | Choose **"Do not uninstall"** |

I recommend the first, written in the README. `/UPDATE` matters: with `/P` alone, installing the
same version again runs the uninstaller.

**Older over newer:** Tauri allows it by default. I would turn it off (`allowDowngrades: false`),
because an older app cannot open a newer database. You can still uninstall first and go back as in §5.

## 5. The database

The installed app uses `%APPDATA%\com.worklogassistant.desktop\worklog.db`, the file you have
today, because the folder comes from the app's identifier. The installer never touches it. The new
version migrates it at its first start, after the verified backup.

**Going back to an older version** after a migration: Quit, uninstall and keep the data, copy the
right `.pre-v<N>.bak` over `worklog.db`, delete `worklog.db-wal` and `worklog.db-shm`, install the
old version. Work recorded after the upgrade is lost. This goes in the README.

Backups are never deleted automatically. They are in the same folder as the database, so they
protect against a bad migration, not against losing the folder or the disk.

### The development version (D)

If both versions share the database, the first `tauri dev` with a new migration upgrades your real
data, and **the installed app cannot open it any more**. They also count as one app, so one must be
quit before the other starts.

I recommend that debug builds become a separate app: identifier
`com.worklogassistant.desktop.dev`, set in one place in the code. The data folder and the
single-instance check both follow the identifier, so both apps can run side by side.

**The tokens must be separated too.** They are in Windows Credential Manager under names such as
`WorklogAssistant/jira/<site>`, the same for both. The app deletes Jira tokens that its own
database does not know when it loads the Jira panel. A development app with an empty database would
therefore **delete the installed app's Jira token**. Debug builds need their own name prefix, with
a test, in the same step.

The cost: development starts with an empty history, and connections have to be added again there.

### Data seen by programs that Claude starts

The Claude desktop app is a packaged Windows app, and Windows gives it private copies of files under
`%APPDATA%`. I compared the file lists, without opening any database:

| Seen from | `worklog.db` |
|---|---|
| Your own terminal (the real folder) | 3.6 MB, changed today |
| A command run by Claude Code in the desktop app | 143 KB, from 2026-12-08, next to the **real** `-wal` and `-shm` files |

- An installer started by Claude could end up in that private storage too. **You start the setup
  yourself**, from Explorer or your own terminal.
- Throwaway tests on 2026-12-22 showed that this mix **loses saved rows without an error**, and that
  removing the old copy is not enough: rows can also be lost if Claude's process opens the database
  first (ADR-0021).
- `worklog-mcp.exe` now refuses such a database and never writes to its files (Stage 11.5). Since
  step 15.1 the app refuses to start there too (L).
- The old private copy was moved to a backup folder on 2026-12-23, with your approval.

## 6. Uninstalling (F)

Tauri's uninstaller keeps the data unless you tick **"Delete the application data"**. The box is not
ticked by default. If ticked, it deletes the whole data folder: **the database and all its backups**.

I recommend a second question in an installer hook: "This deletes all recorded work and its
backups. This cannot be undone." The default is No, and a silent uninstall never deletes.

| Removed | Kept |
|---|---|
| Program files, shortcuts, uninstall entry, Start with Windows entry | Database, backups, tokens in Credential Manager, your Claude client configuration |

The tokens stay even if you delete the data. The README says to remove the connections in the app
first, or to delete the `WorklogAssistant/…` entries in Credential Manager.

## 7. When the app cannot start

If the database is newer than the app, locked, or its backup fails, `setup` returns an error and
Tauri 2.13 panics. In a release build there is no console: **you would click the icon and nothing
would happen**. In the tray version with Start with Windows this could go unnoticed for days.

I recommend a native message with the reason and what to do, then exit (K). It names the database
folder and contains no recorded data. A log file is not part of this stage.

**Private storage (L):** the app uses the same message to refuse to start when Windows redirects its
database, `-wal` or `-shm` into another program's private folder (§5). It uses the server's test, the
real path of the file lies in `Packages\<name>\LocalCache`, and runs it **before** opening the
database. New files are redirected too, so the test must also work when no database file exists yet.

## 8. Shipping `worklog-mcp.exe` (I)

Both programs must have the same schema version, so they are always installed together, side by
side. The path for your Claude configuration becomes
`C:\Users\<you>\AppData\Local\Worklog Assistant\worklog-mcp.exe` and stays the same after upgrades.
The installer does not write any Claude configuration.

**How it gets in:** as a bundled *resource*, listed in a separate file, `tauri.bundle.conf.json`,
used only for building the installer.

| Detail | Reason |
|---|---|
| A separate file | Tauri's build script checks these files in **every** build. In the main file, `cargo check` would fail until the server has been built once |
| Resource, not *sidecar* (`externalBin`) | A sidecar needs a copy with the platform in its name, and the build stops if a client is using `target\release\worklog-mcp.exe` |
| `bundleVCRuntime: true` | `worklog-mcp.exe` needs `VCRUNTIME140.dll`; Tauri builds it only into the main program |

**The file lock:** Claude keeps the server running, which locks its file, and the installer checks
only the main program. A hook uses Tauri's own check for the second file, on install and uninstall.
Closing it is safe: it only reads, and keeps nothing open between calls.

- Step 15.3 needs the Stage 11.5 server, with its database check, to be committed first.
- Restart the Claude client after an upgrade. If the client starts the old server again during the
  installation, close the client first. To be tried.

## 9. Icon and version

**Icon (H, chosen on 2026-12-22):** "work blocks", six blocks building up like steps on an indigo
tile, instead of a clock. `tauri icon` creates the sizes from this drawing:

```svg
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64">
  <rect x="2" y="2" width="60" height="60" rx="14" fill="#6366f1"/>
  <g fill="#c7d2fe">
    <rect x="12" y="38" width="12" height="14" rx="3"/>
    <rect x="26" y="38" width="12" height="14" rx="3"/>
    <rect x="40" y="38" width="12" height="14" rx="3"/>
  </g>
  <g fill="#ffffff">
    <rect x="26" y="22" width="12" height="14" rx="3"/>
    <rect x="40" y="22" width="12" height="14" rx="3"/>
  </g>
  <rect x="40" y="10" width="12" height="10" rx="3" fill="#6ee7b7"/>
</svg>
```

- One icon for light and dark: the tile has a contrast of 4.0 : 1 on `#f3f3f3` and 3.7 : 1 on
  `#202020`. To be looked at on the real taskbar.
- Six blocks are too small at 16 pixels. That size and the tray icons get a simpler drawing with
  three larger steps, and the tray keeps its green dot while tracking. You see it first.
- The clock in the sidebar is replaced too, so the app has one symbol.

**Version (G):** the only source becomes `version` under `[workspace.package]` in `Cargo.toml`.

| Place | Change |
|---|---|
| `tauri.conf.json` | Remove `version`; Tauri then uses the one from Cargo |
| About | Ask the app (`getVersion()`) instead of reading `package.json`; already permitted |
| `package.json` | Remove the field; the package is private |
| `worklog-mcp`, the JSON export, the HTTP user agent | Already use Cargo's version |

Our crate inherits its version from the workspace. The code generator handles this; that the
installer's file name does too is checked in the first build. The first installed version would be
**0.2.0**. Every setup you install gets a higher number.

## 10. Start with Windows (J)

A switch in Settings, **off by default**, in the installed app only.

- On: Windows starts the app at sign-in with `--autostart`. The window stays hidden and the tray
  icon shows "not tracking". **It never starts tracking.**
- If the tray icon cannot be created, the window opens. It must never run invisibly.
- The window is created hidden and shown by the app, so nothing flashes at sign-in.
- The registry is the only record, so the switch shows the real state, including when you turn it
  off in Task Manager. The app never turns it on again by itself.
- The text beside it says: "Opens in the tray when you sign in. Tracking starts only when you start it."

**Dependency:** `tauri-plugin-autostart` 2.7, called from Rust only, so the page gets no new
permission. It brings in `auto-launch` 0.6 and Microsoft's `windows-registry`. Its current source
puts quotes around the path, which matters because your user folder contains a space. The entry has
the product name, which is the one the uninstaller removes.

One catch: if the app runs as administrator, the plugin writes the entry for all users, and the
uninstaller does not remove that one. The switch is therefore refused while running as administrator.

## 11. Changes

| Change | Where |
|---|---|
| Targets, publisher, no downgrades | `tauri.conf.json` |
| Server, runtime, build command for the installer | `tauri.bundle.conf.json`, NEW |
| Second question, closing the server | `src-tauri/windows/hooks.nsh`, NEW |
| Development identity, start-up message, hidden start | `src-tauri/src/lib.rs`, `window.rs` |
| Token prefix for debug builds | `crates/worklog-credentials` |
| Switch | `src-tauri/src/autostart.rs`, NEW; Settings page |
| Icons, version | `icons/`, `icons/tray/`, the sidebar, `Cargo.toml`, `package.json`, `App.tsx` |
| Script `npm run installer` | `package.json` |
| Documents | ADR-0024, README, `DATABASE.md` |

No database migration.

## 12. Testing

| Area | Automatic tests |
|---|---|
| Development identity | Debug and release have different identifiers and token prefixes; a development store never lists or deletes an installed app's token |
| Start-up message | Text for newer database, locked, failed backup, private storage; no recorded data in it |
| Private storage | A redirected database, `-wal` or `-shm` is refused before anything is opened; the normal folder is accepted |
| Hidden start | `--autostart` hides only when the tray exists; it never starts tracking |
| Version | `worklog-mcp --version` equals the app's version |

**What you try**, with a copy of the data folder made first (Quit, then copy it):

1. Run the setup from Explorer. Note any warning. The history is there and About shows 0.2.0.
2. Start tracking, hide the window, install a higher test version with `/P /UPDATE /R`. The session
   is saved up to that moment and marked interrupted, without "closed unexpectedly".
3. The same with the normal window and "Do not uninstall".
4. The same while a Claude client is using `worklog-mcp.exe`.
5. Turn on Start with Windows, sign out and in: tray icon, no window, not tracking. Upgrade: still on.
   Turn it off in Task Manager: the switch shows off.
6. Run the development version beside it. Open Sources there; the installed app's tokens still work.
7. Uninstall without the box: the data is still there. Install again: the history is back.
8. Tick the box and answer No: the data is still there.
9. Try to install an older version: refused.

The start-up message is tested with a temporary database, not with yours.

## 13. Decisions

All twelve were approved on 2026-12-22; H is your choice of icon, the others are as recommended.

| | Question | Recommended | Alternative |
|---|---|---|---|
| A | Installer | **NSIS, current user only** | MSI, or per machine |
| B | Signing | **Unsigned** for your own PC | Buy a certificate now |
| C | Publisher shown by Windows | **Your name**: "Ricko Virnanda" | "Worklog Assistant". Hard to change later |
| D | Development version | **Own data folder and own tokens** | Share both, and never run a new migration in development while you need the installed app |
| E | Upgrading | **`/P /UPDATE /R`**, documented; downgrades refused | The normal window only |
| F | Deleting data on uninstall | **Keep Tauri's box, add a second question** | Ignore the box, so uninstalling can never delete data |
| G | Version | **`Cargo.toml` only**, first installed version 0.2.0 | Keep the copies and add a test that they agree |
| H | Icon | **Chosen: work blocks** (§9), also for the tray and the sidebar | – |
| I | `worklog-mcp.exe` | **In the same setup**; the installer closes it if it runs | Ship it separately |
| J | Start with Windows | **In this stage**, off by default, with the official plugin | Later, or about 60 lines of our own registry code |
| K | Failed start | **A native message** | Also write a log file |
| L | App started inside Claude's private storage | **Refuse to start, with a message**, in step 15.1 | Only the warning in the README |

J approves one new dependency.

## 14. Steps

Each step ends with `cargo fmt --check`, clippy with `-D warnings`, `cargo test --workspace` and
`npm run build`. Each is committed after your go-ahead.

| # | Step | Done when |
|---|---|---|
| 15.1 | ADR-0024; separate development identity and tokens; start-up message; refusing private storage | Tests pass; item 6, development side |
| 15.2 | One version source; the icon | About shows the version; you approved the small sizes |
| 15.3 | Installer configuration, hooks, `worklog-mcp.exe`; first setup file | **You try items 1–4 and 6–9** |
| 15.4 | Start with Windows | Item 5 |
| 15.5 | README (install, upgrade, go back, uninstall), `DATABASE.md`, status here | Documents reviewed |

15.1 comes first, so that no installed app exists while development can still change its data.

## 15. What is verified and what is not

| Claim | Basis |
|---|---|
| Install modes, WebView2 options, hooks, version fallback, signing, `tauri icon` | Tauri documentation (Context7) and the schema in CLI 2.13.0 |
| Closing the app, upgrade pages, `/P /UPDATE /R`, what the uninstaller deletes | The NSIS scripts inside the installed CLI 2.13.0 |
| Restart Manager messages and the 30 seconds | Microsoft Learn |
| `WM_ENDSESSION`, start-up panic, resource and sidecar copying | Source of tao 0.38.0, tauri 2.13.0, tauri-build 2.8.0 |
| Start with Windows | Source of plugin 2.7.0; `auto-launch` from its GitHub main branch (0.6.1), not the published package |
| `VCRUNTIME140.dll`, WebView2 159, Smart App Control off | Read on your PC |
| Database backup, version check, Jira token clean-up | This repository |

**Needs a trial:** that a hidden app really saves its session during an upgrade; SmartScreen; the lock
on `worklog-mcp.exe` and how clients react; the version in the installer's name; the resource
together with `bundleVCRuntime`; the hidden start at sign-in; which files a server started by
Claude Desktop sees.

## Risks

| Risk | Mitigation |
|---|---|
| The upgrade ends the app by force | Item 2 before real use; recovery loses at most about 30 seconds |
| The delete box is ticked by habit | Second question, default No |
| A Tauri update changes the installer scripts | The CLI version is fixed in `package-lock.json`; repeat items 2–4 and 7–8 after updating it |
| The app and the server get out of step | One setup installs both; the server refuses an unknown schema |
| Real data is used while testing | A copy of the folder first |

## Out of scope

- An automatic updater: it needs a signing key and a place to publish.
- Giving the app to others: needs signing and another look at Claude's terms (Phase 6 §3).
- Building the installer on a server, a log file, automatic clean-up of backups, writing Claude's
  configuration, ARM64, macOS and Linux.
