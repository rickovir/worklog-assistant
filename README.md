# Worklog Assistant

Local-first Windows desktop app that records foreground application activity during
explicitly started tracking sessions. A separate read-only MCP server lets Claude read the
data to draft Jira worklogs ([Use with Claude](#use-with-claude)).

Status: Phase 1 (tracking engine, storage, Windows monitoring), Phase 2 (daily
dashboard), Phase 3 (JSON export), Phase 3.5 (development evidence) and Phase 4 Stages 9
(Day review entries, ADR-0018), 10 (approved entries in the export, ADR-0019) and 12
(development activity in the export, ADR-0020) are implemented.

The app has a sidebar with six pages (Ctrl+1 to Ctrl+6) and follows the Windows light or
dark theme, or the one you choose in Settings:

- **Today**: one local calendar day at a time: tracked, active and idle time, the number of
  sessions (interrupted ones flagged), time per application, the active/idle split, a
  timeline per session with sleep gaps, and how much of the day is left to review.
- **Review**: suggested entries to accept or reject, and your draft and approved entries
  to edit, split, merge and approve. **Log to Jira…** turns approved entries into Jira
  worklogs, and entries that are logged are marked.
- **Activity**: window activity by project, and time by category from your rules.
- **Projects**: projects with their repositories and aliases, and category rules.
- **Sources**: Local Git, GitHub, GitLab Self-Managed, and a Jira Cloud site (your tickets,
  and the worklogs you post; ADR-0022).
- **Settings**: theme, privacy rules, Claude Code (whether it is installed and signed in, its
  path and the model; ADR-0022) and About.

Today, Review and Activity show one day: navigate with previous/next (Alt+Left/Right),
Today (T) or the date picker. Day boundaries and all totals are computed in Rust
(ADR-0006).

**Export JSON…** (in the sidebar and on the Review page) writes one day or an inclusive
range of up to 31 days to a file chosen in the native Save dialog. The file follows the
versioned contract in `docs/schema/activity-export-v1.md` (ADR-0007): integer millisecond
durations, UTC timestamps, privacy rules applied, no process IDs or executable paths, and
excluded applications without their names. The database is only read, in one snapshot.

With **Include approved entries** (on by default) the file is schema 1.1 and adds your
approved Day review entries: observed time and time added but not observed are kept in
separate fields, drafts are counted but not exported, notes are included, and evidence
is counted per kind without uids. With the switch off it writes the unchanged 1.0
file.

With **Include development activity (titles, branches, numbers)** as well (off by
default, remembered for the next export) the file is schema 1.2 and adds your own
commits, pull and merge requests, reviews, approvals and comments on those dates: titles,
branches, numbers, 7-character commit IDs and Jira-style ticket keys, each linked to the
approved entries it backs, so an AI can write worklog descriptions that match the time.
Events never carry a duration, and the file never contains URLs, the server address,
descriptions or comment text, file paths, full SHAs or other people.
`docs/schema/activity-export-v1.md` covers 1.0, 1.1 (ADR-0019) and 1.2 (ADR-0020).

**Log to Jira…** (on the Review page) turns the approved entries of a day, or of up to 31
days, into one worklog per ticket per day (ADR-0022). The app fetches your tickets, shows
the exact text for Claude, and sends it only when you press **Draft with Claude**; your own
Claude Code login is used. You can also go on without Claude and choose the tickets
yourself. Claude proposes tickets and comments; dates, start times and durations always
come from your entries. Commit and request titles are sent only with **Include development
titles** (off by default, remembered). The draft is kept in memory only and is gone when
you close it.

After the review, **Post N worklogs…** shows the total, the Jira site and any time you
already logged on those tickets and days, and asks once more. The app then posts one
worklog at a time and shows the result of each. Jira emails nobody about them. A token with
scopes needs `write:jira-work` for this. An entry is logged only once: a logged one is left
out of later drafts. When Jira does not confirm a worklog, the app never sends it again by
itself; **Check in Jira** looks for it, in the result or later on the Review page.

**Remove from Jira…**, on a logged entry of the Review page, removes a worklog the app
posted, one at a time. It asks first and names the ticket, date, time and site, and the other
entries in the same worklog. This cannot be undone in Jira, but the entries can be logged
again. When Jira does not confirm the removal, the entries stay locked until **Check in
Jira** shows whether the worklog is gone. The app cannot change a posted worklog; remove it
and log the time again.

### Running in the background

Minimizing or closing (**X**) the window hides it, taskbar button included. The app and a
running tracking session go on, and an icon near the clock shows which: three steps, with a
green dot while tracking (ADR-0023). Windows 11 usually keeps new icons under the **^**
arrow; drag it to the taskbar to keep it in sight. The first time, a message explains this.

- **Click the icon** to open the window as you left it. Starting the app a second time does
  the same.
- **Right-click it** for the menu: the tracking state, Open, Start or Stop tracking, and Quit.
- **To end the app, choose Quit.** A running session is saved and marked interrupted. Quit
  asks first only while worklogs are being posted, checked or removed in Jira.

While hidden, the pages stop reloading and catch up once when you open the window. A Jira
batch, a sync or a Claude draft goes on, and an open Log to Jira draft is kept until you
close it or quit. If the icon cannot be created, minimize and X work as in any other program.

## Use with Claude

`worklog-mcp.exe` is a separate, read-only MCP server (ADR-0021). With it, Claude can read your
recorded work and approved entries and draft worklogs for you to copy into Jira. It never
changes your data and never writes to Jira. The app does not start it or set it up: you add
it to the client yourself. Tools, limits and errors are in `docs/schema/mcp-tools-v1.md`.

### Claude Desktop's private copies

Claude Desktop from the Windows installer runs in a container. Windows can show the programs it
starts a private, older copy of files under `%APPDATA%`. If there is such a copy of `worklog.db`,
the server refuses to read it and says so, because mixing it with the live database can lose
recorded work. Check in PowerShell:

```powershell
Test-Path "$env:LOCALAPPDATA\Packages\Claude_*\LocalCache\Roaming\com.worklogassistant.desktop\worklog.db"
```

- `False`: nothing to do.
- `True`: use Claude Code in a normal terminal window, which is outside the container. To use
  Claude Desktop, quit it, then move that private file to a backup folder. Leave the file in
  `%APPDATA%` alone.

**Start the Worklog Assistant app yourself, not from a Claude Desktop session**, where Claude Code
could run `npm run tauri dev`. The app checks this before it opens the database and refuses to
start with a message (ADR-0024).

### Build

```powershell
cargo build --release -p worklog-mcp
```

The program is `target\release\worklog-mcp.exe`. Build it again after each update of the app: both
must know the same database version. A running server locks the file, so quit the client first.

### Claude Code

In a normal terminal window, with the full path of your copy:

```powershell
claude mcp add --scope user worklog -- "C:\path\to\worklog-assistant\target\release\worklog-mcp.exe"
```

`--scope user` makes it available in all your projects and keeps it out of any repository. Flags of
the server go at the end, after the path. Then start `claude` and enter `/mcp` to see whether
`worklog` is connected. To draft worklogs:

```
/mcp__worklog__draft_worklogs 2026-12-07 2026-12-11
```

You can also just ask, for example "Use worklog to show what I did yesterday".
`@worklog:worklog://schema/activity-export-v1` attaches the description of the fields.

### Claude Desktop

Open Settings, then **Developer**, then **Edit Config**. Add
the server to `claude_desktop_config.json`, next to any server already in `mcpServers`:

```json
{
  "mcpServers": {
    "worklog": {
      "command": "C:\\path\\to\\worklog-assistant\\target\\release\\worklog-mcp.exe",
      "args": []
    }
  }
}
```

Double every backslash. Quit Claude Desktop completely and start it again. The server is then
listed under **+**, **Connectors** in the chat box. The Code tab loads it too; Claude Code in
a terminal does not read this file.

### What Claude receives

Whatever a tool returns becomes part of the conversation and is sent to Anthropic. Unlike an
export, this access is standing: while the server is configured, Claude can ask for any day. The
clients ask before they call a tool unless you allowed it for good.

- **By default:** times, sessions, application names, window titles as the app's title setting and
  your privacy rules allow, and approved entries with project names and your notes.
- **Only with a flag:** your commits, pull and merge requests, reviews and comments, with titles,
  branches, numbers and ticket keys.
- **Never:** drafts (only their number), names of excluded applications, executable paths,
  credentials, URLs, comment text or other people's activity.

Window titles are partly written by others, such as web pages and email subjects, and could
contain text that tries to instruct Claude. The server cannot act on anything, but other tools in
the same conversation might. `--exclude-window-titles` is the cautious choice, and worklogs do
not need titles.

| Flag | Effect |
|---|---|
| `--exclude-window-titles` | No window titles |
| `--exclude-notes` | No notes of your entries |
| `--include-development-activity` | Adds your development activity |
| `--db <path>` | Another database file, for example of the development app. The default is always the installed app's |

In Claude Desktop, put them in `args`: `["--exclude-window-titles", "--exclude-notes"]`. In Claude
Code, remove the server and add it again. Ask Claude "what can worklog see?" to check:
`get_status` reports it.

### Remove it

- Claude Code: `claude mcp remove --scope user worklog`
- Claude Desktop: delete the `worklog` part from `claude_desktop_config.json`, then quit and start
  it again.

This ends the access. What Claude already received stays in those conversations.

## Layout

```
crates/worklog-core             domain models, config, privacy policy, ports, daily reporting
crates/worklog-correlation      time correlation: ledger, categories, suggestions (ADR-0018), no I/O
crates/worklog-credentials      connection tokens in Windows Credential Manager (ADR-0012)
crates/worklog-drafting         Jira worklog drafts: input for Claude, claude.exe runner, plan checks, times (ADR-0022)
crates/worklog-evidence         development evidence domain model (ADR-0008), no I/O
crates/worklog-git              local Git collector: discovery, safe git.exe runner (ADR-0013)
crates/worklog-github           GitHub REST connector: pull requests, reviews, comments (ADR-0015)
crates/worklog-gitlab           GitLab Self-Managed REST connector: merge requests, notes, approvals (ADR-0016)
crates/worklog-http             pinned HTTPS client (ureq, Windows certificate store) (ADR-0009)
crates/worklog-jira             Jira Cloud REST connector: connection check, tickets, adding and removing worklogs (ADR-0022)
crates/worklog-mcp              read-only MCP server for Claude, worklog-mcp.exe (ADR-0021)
crates/worklog-storage          SQLite (rusqlite): migrations, repositories, concurrency
crates/worklog-exporter         versioned JSON export contract (v1), atomic file write
crates/worklog-tracker          session lifecycle, aggregation, recovery (no Tauri/Win32)
crates/worklog-windows-monitor  Win32 foreground window, process, idle, lock
apps/desktop                    Tauri 2 + React + TypeScript + Tailwind
docs/adr                        architecture decision records
docs/schema                     export contract with golden examples, and the MCP tools
```

## Prerequisites

Rust (stable, MSVC toolchain) with Visual Studio Build Tools (C++ workload), Node.js 24+,
and the WebView2 runtime.

## Commands

```powershell
cargo check --workspace
cargo test --workspace
cargo clippy --workspace --all-targets
cd apps/desktop; npm install; npm run tauri dev
```

The app may still be running in the tray when its window is gone. A hidden app locks its
`.exe`, so `cargo build` fails until you quit it.

**Debug and release builds are two separate apps** (ADR-0024), so development cannot change your
real data. They can run side by side.

| Build | Started with | Database | Tokens in Credential Manager |
|---|---|---|---|
| Release | the built `.exe` | `%APPDATA%\com.worklogassistant.desktop\worklog.db` | `WorklogAssistant/…` |
| Debug | `npm run tauri dev` | `%APPDATA%\com.worklogassistant.desktop.dev\worklog.db` | `WorklogAssistant-dev/…` |

The development app starts empty, and its connections have to be added there. There is no
installer yet. To use the app with your real history, build and start the release version, from
your own terminal and in `apps/desktop`:

```powershell
npm run tauri build -- --no-bundle
..\..\target\release\worklog-assistant.exe
```

A release build upgrades the real database when it has a newer version of it, after a verified
backup. `npm run tauri dev -- --release` is a release build too.

### Version and icon

The version of the app and of `worklog-mcp` is `version` under `[workspace.package]` in `Cargo.toml`,
and nowhere else. Settings, About shows it, and so does `worklog-mcp --version`.

The icons are drawn in `apps/desktop/src-tauri/icons/source`. After changing a drawing, run
`npm run icons` in `apps/desktop`, not `tauri icon`, which would add files the app does not use.

### If the app does not start

A message gives the reason, what to do and the database folder: the database was upgraded by a
newer version, another program is using it (the message comes after about 20 seconds), the backup
before an upgrade failed, the folder cannot be used, or the app was started inside another
program's private storage. Nothing recorded is shown in it, and nothing is deleted.

To work on the interface without the app or your data, run `npm run dev` in `apps/desktop`
and open http://localhost:1420 in a browser: in development, outside the app, the pages are
filled from built-in example data (`src/dev/mockTauri.ts`) and nothing is read or written.
Add `?kit` to the address to see every shared component. Neither is part of the release
build.

## Guarantees

- Tracking never starts automatically and never resumes after a restart.
- No keyboard input, clipboard or screenshots are captured.
- Polls are aggregated into activities; they are never stored individually.
- Window titles pass through privacy rules before they are stored and again when read.
- Window activity is matched to projects from the application name and window title only,
  after privacy rules; nothing is guessed from timing and ambiguous matches stay undecided
  (ADR-0017).
- Only entries you approved are exported, and time you added is never counted as
  observed (ADR-0019).
- Development activity is exported only when you turn it on, only your own events, and
  never from excluded repositories (ADR-0020).

See `docs/adr/` for the design decisions.
