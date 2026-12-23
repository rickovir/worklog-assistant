# Worklog Assistant – Phase 5 Stage 11 (MCP server) proposal

- Status: Approved for implementation. Decisions A–H in §12 as you answered them on
  2026-12-16: all as proposed except B (window titles follow the app's setting, with an
  opt-out flag). Updated 2026-12-17 for Stage 12 (§13): development activity behind
  `--include-development-activity` (Stage 12 decision G), ADR number 0021. Stage 11.1 done
  (ADR-0021, `worklog_exporter::snapshot`, commit `b285d5e`). Stage 11.2 done (commit
  `8c82a66`): `crates/worklog-mcp` as a library (config, `source`, `views`, `query`) with
  view, validation, privacy, size, read-only, schema-skew and dependency tests. 11.3–11.5
  were paused on 2026-12-19 (decision J of `phase-6-jira-worklogs.md`, ADR-0022, which also
  reverses the "no Jira writes" and "no AI inside the app" of §11 for the app itself) and
  **resumed on 2026-12-21, after Stage 13**. Stage 11.3 implemented: `rmcp` 3.16, the four
  tools (`server.rs`) and the `worklog-mcp` program, tested with temporary databases only,
  not yet with Claude Desktop or Claude Code. Stage 11.4 implemented: the prompt
  `draft_worklogs` (`prompts.rs`) and the schema document as a resource, tested the same
  way. Stage 11.5 implemented: `docs/schema/mcp-tools-v1.md` and README "Use with Claude";
  it also changed how the server opens the database, because of Claude Desktop's container
  (ADR-0021; this replaces `OpenMode::ReadOnly` in §2). The trial with your own data is open.
- Date: 2026-12-16
- Scope: a separate, read-only **MCP server** that lets Claude Desktop and Claude Code
  read your recorded work and your approved entries, so Claude can help you draft
  worklogs. It reuses the export contract (ADR-0007, ADR-0019) instead of inventing a
  second one. No Jira writes, no AI inside the app, no background or scheduled work, no
  new monitoring, no schema migration, no change to tracking.

## 1. What exists today (and gets reused)

| Piece | Where | Reuse in Stage 11 |
|---|---|---|
| Read-only connections: `OpenMode::ReadOnly` (no `CREATE` flag, `query_only = ON`, refuses an unknown schema version) | `worklog-storage/src/connection.rs`, `store.rs` | The only way the server opens the database |
| WAL, `busy_timeout`, readers never block the tracker | ADR-0003 | Written for exactly this second process |
| `export_snapshot(start, end)`, `entries_snapshot(days)`: everything in **one** read transaction | `worklog-storage/src/reporting.rs`, `export_entries.rs` | One snapshot per tool call |
| `DateRange::new` (≤ 31 dates, start ≤ end), `resolve(&Local)` → UTC day windows | `worklog-exporter/src/range.rs` | Argument validation and day boundaries, identical to the export |
| `build_export`, `build_export_with_entries` → `v1::ExportDocument` 1.0/1.1 | `worklog-exporter` | Every response is built from a 1.1 document |
| `build_document` + `entry_input` (snapshot → document) | `apps/desktop/src-tauri/src/commands.rs` (private) | Moved to a shared place so desktop and MCP build the same document (decision F) |
| `TrackerConfig::default().gap_threshold()` | `worklog-core/src/config.rs` | Same gap threshold as the desktop export (the app uses the default config) |
| Schema document, consumer rules 1–5 for entries, golden files | `docs/schema/activity-export-v1.md`, `*.example.json` | The rules become part of tool descriptions and the prompt; golden files seed the test fixtures |
| `tokio` 1.54, `schemars` 1.2 | already in `Cargo.lock` (via Tauri) | Needed by `rmcp`; no new runtime family |

ADR-0007 already says: "the future MCP server can call `build_export` directly instead of
parsing files". ADR-0003 already reserves `OpenMode::ReadOnly` "for MCP".

## 2. Data source (decision A)

| Option | Privacy | Consistency | Effort |
|---|---|---|---|
| **A1. Database, read-only** (recommended) | Claude can read any day whenever you ask it, without a per-export act. Exposure is controlled by adding the server to a client config at all, plus the flags in §6. | Always current: every call is one read snapshot (sessions, activities, idle, policy, decisions, change codes, projects). The privacy policy is re-applied on read, so a rule you add today hides rows from yesterday too. | Low: the storage and exporter functions exist |
| A2. Exported JSON files you chose | Strongest consent: Claude sees only what you exported, frozen. | Stale as soon as you review further; files of different dates and versions (1.0/1.1) must be merged; a 1.0 file has no entries. The server must be told a folder, parse files and guard against huge or malformed ones. | Medium: a reader for 1.0/1.1, folder scanning, size limits |
| A3. Both | Both of the above | Two code paths that can disagree on the same date | Highest |

Recommendation **A1**. The export already promises "the database is only read, in one
snapshot", and WAL readers never block the tracker (ADR-0003). Files remain useful for
sharing, and a later minor stage can add a `--files <folder>` mode without changing the
tools, because every tool works on a 1.1 document either way.

### How the database is used

- Opened per tool call with `OpenMode::ReadOnly` and closed when the call ends. No
  connection, and above all no read transaction, is held between calls: a long-lived
  reader would stop WAL checkpoints and let the `-wal` file grow while you track.
- `ReadOnly` has no `SQLITE_OPEN_CREATE`, so a missing database is an error, never a new
  file. `query_only` refuses every write statement. SQLite may still create the shared
  memory index (`worklog.db-shm`) when it is missing, exactly as the desktop export does
  today; no row is ever written.
- `migrations::verify` refuses an unknown `user_version`. If the app was updated and
  migrated past what the server knows, every tool returns "Worklog Assistant was updated;
  update worklog-mcp to the same version" instead of guessing.
- Reads run on `tokio::task::spawn_blocking` (rusqlite is synchronous).

## 3. Process model and transport (decision G covers the SDK)

- **A separate binary**, `worklog-mcp.exe`, from a new crate `crates/worklog-mcp`
  (picked up by the existing `crates/*` workspace glob). It does not link Tauri, the
  tracker, the Windows monitor, credentials, HTTP, Git, GitHub or GitLab crates.
  Dependencies: `worklog-core`, `worklog-storage`, `worklog-exporter`, `rmcp`, `tokio`,
  `serde`, `serde_json`, `schemars`, `chrono`, `thiserror`, `tracing`, `tracing-subscriber`,
  and `iana-time-zone` (the zone's name in every response, as in the desktop export; `chrono`
  already brought it in).
- **Transport: stdio.** The client (Claude Desktop or Claude Code) starts the binary as a
  child process and talks JSON-RPC over stdin/stdout. Logs go to **stderr only**
  (`tracing-subscriber` with `with_writer(std::io::stderr)`), because anything else on
  stdout breaks the protocol. No HTTP listener, no port, no network.
- **Lifetime:** exactly as long as the client keeps it. It exits when stdin closes. No
  background threads, timers, caches or file watchers; between calls it does nothing.
- **Finding the database:** `--db <path>` if given; otherwise
  `%APPDATA%\com.worklogassistant.desktop\worklog.db` (from the `APPDATA` environment
  variable, the same folder Tauri resolves for the app identifier). The path is fixed at
  start; tools take no path argument, so Claude cannot point the server at another file.
  If the file is missing, the server still starts and every tool returns "No Worklog
  Assistant database found at …; start the app once" (so the client shows a useful
  message instead of a failed server).
- **Never starts tracking or writes anything:** the crate has no call to
  `start_session`, `stop_session` or any `ActivityStore`/`WriteStore` method; a test
  asserts the binary's dependency set (§9) and every tool is annotated
  `readOnlyHint: true`, `idempotentHint: true`, `openWorldHint: false`.
- **Time zone:** the OS zone (`chrono::Local`), read on every call, exactly as the
  dashboard and export do (ADR-0006). Tools take local dates only; there is no time-zone
  argument, and every response states the zone it used (`timeZone.name`, offsets).
  Since the server runs as the same Windows user on the same machine, it sees the same
  zone as the app.

### Client configuration (documented in the README, not written by the app)

Claude Desktop, `claude_desktop_config.json`:

```json
{
  "mcpServers": {
    "worklog": {
      "command": "C:\\Program Files\\Worklog Assistant\\worklog-mcp.exe",
      "args": []
    }
  }
}
```

Claude Code: `claude mcp add worklog -- "C:\Program Files\Worklog Assistant\worklog-mcp.exe"`
(user scope recommended, so the server is not committed into a project's `.mcp.json`).
The exact install location depends on packaging, which is out of scope here (§11); during
development the path is `target\release\worklog-mcp.exe`.

## 4. Tools, resource and prompt (decisions E and H)

All tools are read-only, take local dates `YYYY-MM-DD`, and are validated with
`DateRange::new` (start ≤ end, at most **31** dates). Invalid arguments are protocol
errors (`invalid_params`) with a readable message; a database problem is a tool error
(`isError: true`) whose text says what to do. Responses are **structured content**
(JSON matching a published output schema) plus the same JSON as text for clients that
only read text.

| Tool | Arguments | Returns |
|---|---|---|
| `get_status` | — | Server version, export schema version (`1.1`), database found and schema version, OS time zone and **today's local date**, what is exposed (`windowTitles`, `notes`), the 31-day limit. Lets Claude resolve "yesterday" and "last week" correctly. |
| `list_days` | `startDate`, `endDate` | One row per date: `trackedMs`, `activeMs`, `idleMs`, `unrecordedMs`, `sessionCount`, entry summary (`approvedCount`, `observedActiveMs`, `observedIdleMs`, `unobservedMs`, `draftCount`, `changedCount`) and a derived **`reviewState`**: `noActivity` (nothing tracked, nothing decided), `notReviewed` (tracked, no entries), `inProgress` (`draftCount > 0`), `reviewed` (approved entries, no drafts). Small: ~300 bytes per day. |
| `get_entries` | `startDate`, `endDate`, `groupBy`: `none` \| `day` \| `project` \| `category` \| `dayProject` (default `dayProject`, the shape of a worklog) | Approved entries as the 1.1 `Entry` (unchanged contract), the `projects[]` they use, and per-group totals that keep `observedActiveMs`, `observedIdleMs` and `unobservedMs` **separate**. Plus `warnings`: dates with drafts, entries with `changes`, dates `notReviewed`. This is the tool worklog drafting runs on. |
| `get_day` | `date`, `detail`: `summary` \| `timeline` (default `summary`), `cursor` (timeline pages) | One date as a 1.1 document: day summary, sessions, applications, entries. With `timeline`, the timeline entries in pages (§5). Window titles only per §6. |

Not proposed: a tool returning the whole 31-day 1.1 document. It can be megabytes (every
activity of every day) and would be truncated by clients; `list_days` + `get_entries` +
`get_day` cover the same data in pieces Claude can use.

**Resource** (static): `worklog://schema/activity-export-v1`, the schema document
(`docs/schema/activity-export-v1.md`, embedded with `include_str!`), so Claude can read
the field meanings and consumer rules. Claude Code can attach it with an `@` mention.

**Prompt**: `draft_worklogs(startDate, endDate)`. Expands to instructions that make the
consumer rules operational: call `get_status`, then `get_entries` with `dayProject`;
draft one worklog line per day and project from the entries' notes and categories; use
observed time as the duration and list added-not-observed time separately (never add it
to observed time); flag days with drafts as unfinished and entries with changes as
"check in the Day review"; never invent work for `notReviewed` days, ask instead; output
a table to copy into Jira. The prompt says Claude must not create or change anything in
Jira (it has no tool for it here). In Claude Code this appears as the slash command
`/mcp__worklog__draft_worklogs`.

Every tool description carries the relevant consumer rules in one or two sentences
(unobserved ≠ observed; drafts mean unfinished; changed entries deserve a second look;
`unrecorded`/`idle` are not work), because tool descriptions are what Claude reliably
reads.

## 5. Output size limits

Clients cap how much tool output they keep (Claude Code warns on large MCP outputs and
truncates past a limit, by default about 25,000 tokens; not re-verified here). The
server stays well below that:

- A response budget of **48 KiB** of JSON per call (roughly 12–16k tokens).
- `list_days` and `get_entries` fit easily for 31 days in normal use (entries are
  decisions, typically a handful per day). If `get_entries` would exceed the budget, it
  returns the group totals for the whole range plus entries for as many days as fit,
  with `truncated: { nextStartDate }`, so Claude can ask for the rest.
- `get_day` with `timeline` pages the timeline: at most **400** timeline items per page,
  then cut further to the byte budget, with an opaque `cursor` (`date` + index, checked
  against the day's item count; a stale cursor restarts with a warning). Activities are
  not merged or summarised: a page is the exported timeline, cut.
- Every truncation is explicit (`truncated` object); nothing is silently dropped.

## 6. Privacy (decisions B, C and D)

**What leaves the machine.** Anything a tool returns is sent by the client to Claude, i.e.
to Anthropic's API, as part of the conversation. The README and `get_status` say so
plainly. The server itself makes no network connection.

| Data | Export 1.1 today | MCP default (proposed) |
|---|---|---|
| Totals, sessions, idle/unrecorded, app process names (e.g. `Code.exe`) | Yes | Yes |
| Window titles (`titleState: full`) | Yes, when your title setting is `full` | **Same as the export**: yes when your title setting is `full`; `--exclude-window-titles` hides them for MCP only (decision B) |
| Approved entries: ids, kind, origin, project name, category, times, ranges, evidence counts, change codes | Yes | Yes |
| Your notes on approved entries | Yes | Yes (they are the worklog description); `--exclude-notes` turns them off (decision C) |
| Drafts | Counted only | Counted only |
| Excluded apps' identity, PIDs, executable paths, rule patterns, evidence uids/SHAs/URLs, repositories, project descriptions/aliases, credentials, tokens | Never | Never |

Titles follow your app setting (decision B), so MCP never shows more than the JSON
export would, and the privacy rules and title mode you already manage in the app are the
one place that decides. Two things to keep in mind, which the README states: MCP access
is standing (Claude can read any day while the server is configured), whereas a file
export is one deliberate act; and titles are text written by others (web page titles,
email subjects), which could contain instructions aimed at Claude. If you want worklog
help without titles, start the server with `--exclude-window-titles`: Claude still gets
process names, times and your entries, which is what a worklog needs.

How titles are removed with `--exclude-window-titles`: after building the 1.1 document, every activity with
`titleState: full` gets `windowTitle: null` and `titleState: redacted`, and
`privacy.titleMode` becomes `redacted`. That reuses the existing meaning of `redacted`
("hidden by a privacy setting") and keeps the documents valid 1.1. Tested on the
serialized text (§9).

**How you see and control it (decision D):**

- The flags live in the client configuration you write (`args`), next to the decision
  to add the server at all. No app setting and no database change.
- `get_status` reports exactly what is exposed, so you can ask Claude "what can you see?".
- Claude Desktop and Claude Code show each tool call and its result, and ask for
  permission before calling a tool unless you allowed it.
- Removing the server from the client configuration ends all access.

## 7. Rust MCP SDK (decision G)

Looked up with Context7 (`/websites/rs_rmcp_rmcp`, docs.rs for `rmcp`):

- `rmcp` is the official Rust SDK (`modelcontextprotocol/rust-sdk`). The docs.rs page
  for the latest version shows `rmcp = { version = "3", default-features = false,
  features = ["base64", "macros", "server", "transport-io"] }`, with `default-features =
  false` used to leave out its `chrono` feature (it cites advisory RUSTSEC-2026-0543).
- Server API: `#[tool_router]` on an `impl` with `#[tool(name, description)]` methods
  taking `Parameters<T>` (`T: Deserialize + schemars::JsonSchema`) and returning
  `Json<U>` (structured output) or `Result<CallToolResult, ErrorData>`;
  `#[tool_handler] impl ServerHandler` (or `#[tool_router(server_handler)]` for
  tools-only servers) generates `list_tools`/`call_tool`/`get_info`;
  `#[prompt_router]`/`#[prompt]` for prompts; `list_resources`/`read_resource` are
  `ServerHandler` methods.
- Transport: `rmcp::transport::stdio()` (feature `transport-io`) returns Tokio
  stdin/stdout; `service.serve(stdio()).await?.waiting().await?` runs until the client
  closes. Note from the docs: a pending stdin read cannot be cancelled, so shutdown waits
  for stdin EOF, which is what a stdio child gets when the client exits.
- Errors: `ErrorData::invalid_params(..)` for bad arguments, `CallToolResult::error(..)`
  for failures the caller should see. `ToolAnnotations` has `read_only`/`idempotent`
  setters.

**Verified in step 11.3** (2026-12-21; docs.rs through Context7, the source of the crate,
and our tests):

- **Version:** 3.16.0 is the latest. Its minimum Rust version is 1.88, and the crates it
  adds need at most 1.89, below our `rust-version = 1.92`.
- **Pin:** `~3.16.0`, one minor, because the macros are the API surface most likely to
  change between minors. `default-features = false` with `macros`, `server` and
  `transport-io`; `base64` is not needed.
- **Annotations:** `#[tool(description = …, annotations(title = "…", read_only_hint = true,
  idempotent_hint = true, open_world_hint = false))]`. `description` takes a constant.
- **Protocol revision:** in the `initialize` handshake the server agrees to the client's
  revision from 2024-11-05 to 2025-11-25, and answers 2025-11-25 to a newer or unknown one.
  Revision 2026-07-28 has no handshake; the SDK serves it too (`server/discover`). Which
  revision Claude Desktop and Claude Code offer today was not checked: any of these works.
- **`stdio_pipes`:** no use here. Outside Linux it falls back to the same blocking handles
  as `stdio()`.
- **RUSTSEC-2026-0543:** it does concern our `chrono`. It is informational, "chrono is
  unmaintained", covers every version and names no vulnerability. `rmcp` without its
  `chrono` feature adds no use of it, but the whole workspace already depends on `chrono`;
  replacing it is a decision for the workspace, not for this stage. `cargo audit` and
  `cargo deny` are not installed here, so the other new crates were not scanned.
- **Arguments:** `Parameters<T>` turns a missing or mistyped argument into a tool error, not
  `invalid_params`. To keep §4, `server.rs` takes the raw arguments and parses them itself.
- **Logs:** `rmcp` logs rejected arguments at `warn` and whole responses at `trace`. The
  program therefore logs only its own events and ignores `RUST_LOG`.

**Verified in step 11.4** (2026-12-21; the source of `rmcp` 3.16.0 and our tests):

- **Prompt arguments:** for prompts, unlike for tools, `Parameters<T>` does answer a missing
  or mistyped argument with `invalid_params`. `server.rs` still takes the raw arguments, so
  that messages match the tools' and a rejected call is logged.
- **Argument order:** the arguments `#[prompt]` derives from a schema come out sorted by name
  (`endDate` before `startDate`). They are written out by hand, start first, for clients that
  fill them by position.
- **Capabilities:** `#[tool_handler]` and `#[prompt_handler]` on one `impl` generate a
  `get_info` with tools and prompts, but never resources, so `get_info` is written by hand.
  No subscriptions and no list-changed notifications are offered.
- **Resources:** `list_resources` and `read_resource` are plain `ServerHandler` methods; with
  the capability on, `resources/templates/list` answers an empty list by itself.
- **Unknown resource:** `ErrorData::resource_not_found` is code -32002. For a client on
  revision 2026-07-28 the SDK turns it into `invalid_params` (-32602), as that revision asks.
- **Features:** none added; `macros` and `server` cover prompts and resources.

**Verified in step 11.5** (2026-12-22; the official documentation at code.claude.com,
modelcontextprotocol.io and support.claude.com, and Claude Code 2.1.351):

- **`claude mcp add`:** options, then the name, `--`, the program and its flags. Adding with
  `--scope user`, reading back and removing worked with a scratch configuration. The default
  scope is `local`: this project only.
- **Claude Desktop config:** the JSON in §3 is right. Settings, Developer, Edit Config opens the
  file; Claude Desktop must be quit completely afterwards.
- **Code tab:** local sessions load the servers of `claude_desktop_config.json` as well as those
  of Claude Code. The standalone command line does not.
- **Prompt and resource in Claude Code:** `/mcp__worklog__draft_worklogs <start> <end>`, and
  `@worklog:worklog://schema/activity-export-v1`.
- **Output limits (§5):** a warning above 10,000 tokens; above 25,000 tokens or 50,000
  characters the result is saved to a file, not cut. 48 KiB is just below the second limit.
- **Claude Desktop's container:** redirects `%APPDATA%`, with a risk of data loss; the server now
  guards against it (ADR-0021).

**Could not be verified:** how Claude Desktop shows prompts and resources, and its limit for
results; whether Claude Code counts the structured copy, the text copy or both; where Claude
Desktop writes its logs (the two official pages disagree); which protocol revision the clients
offer; that the Chat tab starts servers inside the container, as Code sessions do; and the
server with a real client.

Alternative considered: a hand-written JSON-RPC loop (initialize, tools/list,
tools/call, prompts, resources). Fewer dependencies, but we would own protocol version
negotiation, capability flags, schema generation and future spec changes. Not
recommended.

## 8. Crate and module structure

```
crates/worklog-exporter/
  src/snapshot.rs     NEW (decision F): pub fn document_from_store(store, days, tz, options,
                        include_entries) -> ExportDocument, i.e. build_document + entry_input
                        moved from the desktop commands; storage becomes a normal dependency
                        (it is a dev-dependency today; storage still never depends on exporter)

apps/desktop/src-tauri/src/commands.rs
  export_json         calls worklog_exporter::document_from_store; behaviour unchanged

crates/worklog-mcp/   NEW
  Cargo.toml          [[bin]] worklog-mcp; lib for tests
  src/main.rs         parse flags (std only: --db, --exclude-window-titles, --exclude-notes,
                        --version), stderr logging, current-thread tokio runtime, serve(stdio())
  src/config.rs       Exposure { window_titles, notes }, database path resolution
  src/source.rs       per-call ReadOnly open + one snapshot → 1.1 document (spawn_blocking);
                        error mapping (missing file, schema version, busy)
  src/views.rs        response types (serde + JsonSchema): Status, DayRow, ReviewState,
                        EntriesView, Group, Warnings, DayView, TimelinePage, Truncated
  src/query.rs        pure functions: ExportDocument → views (grouping, review state,
                        privacy stripping, budget/paging). No I/O, no rmcp.
  src/server.rs       rmcp handler: tool router, prompt router, schema resource, annotations,
                        argument structs and validation
  src/prompts.rs      draft_worklogs text
  tests/views.rs      golden responses from fixed documents
  tests/server.rs     in-process protocol tests (client ↔ server over tokio::io::duplex)
  tests/binary.rs     spawn worklog-mcp.exe --db <temp file>; initialize, tools/list, a call
  tests/golden/*.json

docs/
  adr/0021-mcp-server.md            NEW (0020 is Stage 12)
  schema/mcp-tools-v1.md            NEW: tool arguments, response shapes, limits, privacy flags
  README.md                         "Use with Claude": config snippets, what is exposed
  adr/0003, adr/0007                cross-references only
```

`worklog-core`, `worklog-storage`, the tracker and the database schema do not change. No
migration.

## 9. Testing

All tests use in-memory databases or temporary files (`tempfile`); the live database is
never opened. A fixed clock (`generated_at`) and a fixed zone (`chrono-tz`, e.g.
`Asia/Jakarta` and a DST zone) make outputs deterministic; `query.rs` is generic over
the zone so tests do not depend on the machine.

| Area | Tests |
|---|---|
| Views (pure) | Golden JSON per tool from the existing golden documents plus seeded fixtures: `list_days` review states (each of the four), `get_entries` per `groupBy` (totals equal the sum of entries; `unobservedMs` never inside an observed total), warnings for drafts/changes/not reviewed, empty range, DST day |
| Validation | Bad date format, start after end, 32 dates, unknown `groupBy`, bad/stale cursor → `invalid_params` or a clear restart warning |
| Privacy | Serialized responses: seeded window titles appear exactly when the app's mode is `full` and the rule allows them (same as the export); none with `--exclude-window-titles`; none with mode `redacted`, whatever the flags; no note with `--exclude-notes`; never a path, PID, rule pattern, evidence uid, SHA, repository or project description (searching the text for seeded sentinels, as `tests/pipeline.rs` does) |
| Size | A synthetic day of 5,000 activities: every page ≤ 48 KiB, pages concatenate to the full timeline, `truncated` present exactly when needed; `get_entries` truncation by day |
| Read-only | Temp DB: record `PRAGMA data_version` and a checksum of every table before and after calling every tool; equal. A write attempted through the server's connection fails (`query_only`). Missing file → tool error, and no file is created |
| Concurrency | A writer process (the ADR-0003 test harness) commits while the server answers; every response is internally consistent (day totals equal the sum of its sessions) |
| Schema skew | DB with `user_version` + 1 → tool error with the update message |
| Protocol | In-process client: `initialize`, `tools/list` (names, input/output schemas, `readOnlyHint` on every tool), `prompts/get`, `resources/read`, one call per tool |
| Binary | Spawn the built binary with `--db <temp>`: handshake, one call, stdout carries only protocol messages, exits on stdin close |
| Dependencies | `cargo tree -p worklog-mcp -e normal` contains none of tauri, worklog-tracker, worklog-windows-monitor, worklog-credentials, worklog-http, worklog-git, worklog-github, worklog-gitlab |
| Desktop parity | `export_json` builds the same document before and after moving `build_document` (existing desktop tests) |

## 10. Incremental plan

Each step ends with `cargo fmt`, `cargo clippy --workspace --all-targets -- -D
warnings`, `cargo test --workspace`, and a report of changed files. Temporary and
in-memory databases only; the Tauri app is not run.

| # | Step | Done when |
|---|---|---|
| 11.1 | ADR-0021; move `build_document`/`entry_input`/`activity_input` into `worklog_exporter::snapshot`; desktop calls it | Desktop export tests unchanged and passing; the three golden files unchanged |
| 11.2 | `worklog-mcp` crate (lib only): config, path resolution, `source.rs`, `views.rs`, `query.rs` with privacy stripping and paging | View, validation, privacy, size, read-only, schema-skew tests pass; no rmcp yet |
| 11.3 | Add `rmcp` (version verified and pinned), `server.rs`, `main.rs`, stdio | Protocol and binary tests pass; dependency test passes |
| 11.4 | Prompt `draft_worklogs` and the schema resource | `prompts/get` and `resources/read` tests; prompt text reviewed against consumer rules 1–5 |
| 11.5 | Docs: `docs/schema/mcp-tools-v1.md`, README "Use with Claude", ADR cross-references | Docs reviewed; you try it yourself against your own data (the server is only ever started by your client) |

## 11. Out of scope

- Writing to Jira, or to any other service; no Jira API or credentials.
- AI classification inside the app; the server does not interpret, it reports.
- Background or scheduled processing; the server only answers calls while a client
  runs it.
- Any new monitoring (no browser history, source files, clipboard, screenshots or
  window contents beyond what is already stored), and starting or stopping tracking.
- Writing anything to the database: approving, editing or creating entries from Claude.
- An HTTP/SSE transport, remote access, multiple users.
- Packaging and installing `worklog-mcp.exe` with the app, and an app panel that writes
  client configuration; both can follow once the server exists.
- Reading exported JSON files (option A2), as a possible later stage.

## Risks

| Risk | Mitigation |
|---|---|
| Data you did not mean to share reaches Claude | Titles follow your app setting and can be switched off for MCP; notes switchable; read-only; `get_status` says what is exposed; the README says data goes to Anthropic's API when Claude reads it; per-call permission in the clients |
| Prompt injection through titles or notes (text Claude reads as data) | `--exclude-window-titles` available and recommended in the README for cautious use; tool descriptions call all returned text data; the server has no tool that acts, so an injection cannot make it write anything |
| Long reads stall WAL checkpoints while tracking | One short read transaction per call; no connection kept between calls |
| App updated and migrated, server older (or the reverse) | `verify` refuses the unknown version; clear message; build both from one workspace version |
| Claude adds unobserved time to observed time or treats drafts as final | Separate fields, group totals keep them apart, rules in tool descriptions and the prompt, warnings in `get_entries` |
| Large outputs truncated by the client | 48 KiB budget, explicit `truncated`, timeline paging, no full-range document tool |
| `rmcp` API churn (macros) | Pinned minor; all logic in `query.rs` without rmcp, so an SDK change touches only `server.rs` |
| stdio quirks on Windows (stdout pollution, shutdown) | Logs on stderr only; binary test checks stdout; exit on stdin EOF tested |
| Database missing (app never started) or path wrong | Server starts, tools explain; `--db` override; never creates a file |
| Time-zone differences | Same user and OS zone as the app; zone reported in every response; entries stay under their `local_date` (ADR-0019) |

## 12. Decisions (answered 2026-12-16)

| | Decision | Outcome |
|---|---|---|
| A | Data source | **Database, read-only**, one snapshot per call; files later if wanted |
| B | Window titles over MCP | **Follow the app's title setting** (same as the export); `--exclude-window-titles` hides them for MCP only. *Changed from the proposed default (off unless `--include-window-titles`).* |
| C | Notes over MCP | **Included**; `--exclude-notes` to turn off |
| D | Where you control exposure | **Flags in the client configuration** + `get_status`; no app setting, no migration |
| E | Surface | **4 tools** (`get_status`, `list_days`, `get_entries`, `get_day`) **+ prompt `draft_worklogs` + schema resource** |
| F | Shared snapshot→document code | **Moved into `worklog-exporter`** (`snapshot.rs`, storage as a normal dependency) |
| G | SDK | **`rmcp` 3.x**, pinned minor, `default-features = false` with `server`, `macros`, `transport-io` |
| H | Activity detail | **`get_day` timeline available, one day at a time, paged**, titles per B |

## 13. Update for Stage 12 (2026-12-17)

Stage 12 (ADR-0020) added export schema **1.2**: your development activity (commits,
pull/merge requests, reviews, approvals, comments) with titles, branches, numbers, short
SHAs and ticket keys, linked to approved entries. Its decision G, approved with Stage 12:
the MCP server serves it only behind a flag. What that changes here:

- **Flag** `--include-development-activity`, **off by default**, like the Export dialog's
  switch. Without it every response is built from the 1.1 document exactly as above, and
  no event is read. With it the server reads `entries_snapshot_with_activity` and builds
  1.2.
- **Exposure:** `get_status` reports `developmentActivity: true|false` next to
  `windowTitles` and `notes`, and the export schema version it serves (`1.1` or `1.2`).
- **`get_entries`** (with the flag): each entry also carries its `activityIds` and
  `ticketKeys`, the response lists the referenced `activity` events and `repositories`,
  and `warnings` gains the events of the range that no approved entry covers
  (`entryIds: []`), so the prompt can say "also did …, not in an approved entry".
- **`get_day`** (with the flag): the day's `activity` list and its `repositories`.
- **`list_days`** (with the flag): an `eventCount` per day.
- **`draft_worklogs` prompt:** uses ticket keys and event titles for the descriptions,
  never derives time from events (schema consumer rule 1 for development activity), and
  lists uncovered events separately.
- **Privacy table (§6):** development activity row: "Only with
  `--include-development-activity`; never URLs, hosts, bodies, file paths, full SHAs or
  other people (ADR-0020)".
- **Shared code (decision F):** `worklog_exporter::snapshot` moves the desktop's
  `Contents` (records, entries, entries and activity), `build_document`, `entry_input`
  and `activity_input`, so desktop and MCP build byte-identical 1.0, 1.1 and 1.2
  documents.
- **ADR:** the MCP server's ADR is **0021**; 0020 is Stage 12.
- **Tests:** the privacy sentinels of §9 add the Stage 12 ones (host, URL, body, file
  path, full SHA, other people) for responses with the flag, and "no event at all"
  without it.
