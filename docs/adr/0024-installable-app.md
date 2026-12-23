# ADR-0024: An installable app, separate from development

- Status: Accepted. Stages 15.1 (separate development app, the message when the app cannot start,
  refusing private storage) and 15.2 (one version, the icon) implemented, not yet tried in the
  running app. Stages 15.3 to 15.5 (installer, Start with Windows, documentation) are not started
- Date: 2026-12-23
- Builds on: ADR-0003 (concurrency), ADR-0005 (tracking semantics) and ADR-0010 (backup before
  migrating), all unchanged; ADR-0012 (credential storage), ADR-0021 (private copies), ADR-0023
  (background, one running app)
- Proposal: `docs/proposals/phase-8-installable-app.md` (decisions A–L approved 2026-12-22)

## Context

You want to install, upgrade and remove the app like any other program, together with
`worklog-mcp.exe`. Once an installed app holds your real history, development must not be able
to change it, and a start that fails must say so: a release build has no console.

## Decisions

### The approved decisions

| | Decision | Step |
|---|---|---|
| A | One NSIS `setup.exe` for the current user, without administrator rights | 15.3 |
| B | Unsigned, for your own PC | 15.3 |
| C | Publisher: your name, as in the proposal | 15.3 |
| D | Debug builds are a separate app with their own data folder and tokens | **15.1** |
| E | Upgrades with `/P /UPDATE /R`; an older version over a newer one is refused | 15.3 |
| F | Uninstalling keeps the data; deleting it needs a second question, default No | 15.3 |
| G | `Cargo.toml` is the only source of the version; first installed version 0.2.0 | **15.2** |
| H | The "work blocks" icon, also for the tray and the sidebar | **15.2** |
| I | `worklog-mcp.exe` is in the same setup, which closes it if it runs | 15.3 |
| J | Start with Windows, off by default, never tracking by itself, with `tauri-plugin-autostart` | 15.4 |
| K | A native message when the app cannot start; no log file | **15.1** |
| L | The app refuses to start in another program's private storage | **15.1** |

The reasons and the alternatives are in the proposal. The rest of this document is about 15.1 and
15.2.

### Two apps (D)

| | Installed app (release builds) | Development app (debug builds) |
|---|---|---|
| Identifier | `com.worklogassistant.desktop` | `com.worklogassistant.desktop.dev` |
| Database | `%APPDATA%\com.worklogassistant.desktop\worklog.db` | `%APPDATA%\com.worklogassistant.desktop.dev\worklog.db` |
| Tokens | `WorklogAssistant/…` | `WorklogAssistant-dev/…` |

- `identity.rs` is the only place that decides it, from `debug_assertions`. It replaces the
  identifier in Tauri's configuration before the app is built; the data folder, the webview's
  folder and the single-instance check follow it. A test keeps the release identifier equal to
  `tauri.conf.json`, which the installer reads.
- **The build decides, not the command.** `npm run tauri dev -- --release` is the installed app.
- `worklog-mcp` reads the installed app's folder by default, also as a debug build. Claude would
  otherwise get test data without noticing. `--db` points it at the development database.

### Separate tokens (D)

- `WindowsCredentialStore` must be told its `CredentialSpace`; there is no default. Listing,
  reading, writing and deleting all go through that space, so this holds for GitHub, GitLab and
  Jira alike, not only for the clean-up of Jira tokens that made it necessary.
- The database still stores `WorklogAssistant/<provider>/<connection-id>` in both apps. Its
  `CHECK` constraints demand that text, and another one would need a migration. Only the entry in
  the Credential Manager differs. Tokens of the installed app keep their names.

### When the app cannot start (K)

- The database is opened between Tauri's `build` and `run`: a second start has already ended by
  then, and no window exists yet. An error therefore never leaves an empty window behind.
- The message is Windows' own `MessageBoxW`. The dialogs of the Tauri plugin need a running event
  loop. It gives the reason, what to do and the database folder; then the app exits with code 1.
- Reasons: newer database, locked, failed backup, private storage, unusable folder, and any other
  failure. **The texts are fixed**; the text of an error is only logged, because it could contain
  recorded data.
- Any failure while the backup is made, such as a full disk, is now a `BackupError`. Before, only
  a failed comparison was.

### Private storage (L)

Windows shows programs started by Claude Desktop a private copy of files in `%APPDATA%` and puts
new files there; saved rows were lost in tests (ADR-0021). Before it opens or creates anything,
the app checks:

1. `worklog.db`, `-wal` and `-shm`, where they exist, do not resolve into
   `Packages\<name>\LocalCache`. The code is shared with `worklog-mcp`
   (`worklog-storage`, `private_storage.rs`).
2. A **new** file would not go there either. The app creates an empty file directly in `%APPDATA%`,
   resolves its path, and Windows deletes it when it is closed. This is needed at every start, not
   only the first: `-wal` and `-shm` are normally new files.

The test file is beside the app's folder, never in it. The path of the *folder* is no test: seen
from Claude, `%APPDATA%` itself resolves to the normal place (checked on 2026-12-23). If the check
fails, the app does not start.

`worklog-mcp` makes only the first check, because it never creates a file of the database.

### One version (G)

- The only source is `version` under `[workspace.package]` in the root `Cargo.toml`.
  `tauri.conf.json` has none, so Tauri takes the one of the app's Cargo package. `package.json` and
  its lock file have none either.
- About asks the running app with `getVersion()`, which `core:default` permits. In the browser
  preview it shows `0.0.0-example`.
- A test starts `worklog-mcp --version` and compares it with the app's Cargo version, and fails if
  `tauri.conf.json` gets a version again.
- `0.1.0` in the published examples and in the golden files of tests is example text. A new
  version does not change them.

### The icon (H)

| Drawing in `src-tauri/icons/source` | Used for |
|---|---|
| `app.svg`, the approved six blocks | All sizes of the app icon from 24 pixels, the sidebar, the browser tab |
| `small.svg`, three larger steps | 16 pixels in `icon.ico`; the tray while not tracking |
| `small-tracking.svg`, the same with a green dot | The tray while tracking |

- `npm run icons` creates the files from the drawings with `tauri icon` and puts the simple drawing
  into `icon.ico`. It keeps only the files `tauri.conf.json` lists and the two tray icons; those for
  phones and the Store are not kept. Do not run `tauri icon` directly: it would bring them back.
- The steps have no green, unlike the top block of the app icon: green in the tray only ever
  means tracking. The dot is at the bottom right, where it was before; it covers
  the foot of the tallest step.
- The edges of the simple drawing are on whole pixels at 16 and 32 pixels. Windows scales the tray
  icon itself at other display scales.

## Consequences

- Development starts with an empty history, and connections have to be added again there.
- **Until the installer exists (15.3), `npm run tauri dev` no longer shows your real history.** A
  release build does: see "Commands" in the README.
- The two apps can run side by side and look the same.
- A locked database is reported only after the waits of ADR-0003, about 20 seconds, and no window
  is visible meanwhile.
- A release build started from this repository migrates the real database, with the usual backup.
- Redirection that applied to the app's folder but not to `%APPDATA%` itself would be missed by
  the second check. Windows can be configured that way by a package; Claude Desktop's is not.
