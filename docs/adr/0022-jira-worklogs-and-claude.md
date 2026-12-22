# ADR-0022: Jira worklogs from approved entries, drafted by Claude

- Status: Accepted (Stages 13.1 to 13.7 implemented: reading Jira, the connection in
  Sources, the drafting rules, the Claude runner with its settings, the Log to Jira dialog,
  posting, and removing a posted worklog)
- Date: 2026-12-19
- Builds on: ADR-0012 (credentials), ADR-0015 (connector structure), ADR-0018 (entries)
- Amends: ADR-0009 ("all connectors are read-only", "`git.exe` is the only external
  program")
- Reverses: "no AI inside the app" and "no Jira writes" (`docs/proposals/phase-5-mcp-server.md`
  §11, and the approach of ADR-0021)
- Proposal: `docs/proposals/phase-6-jira-worklogs.md` (decisions A–J approved as recommended
  on 2026-12-19)

## Context

You log approved work to Jira by hand. ADR-0021 chose an MCP server so that Claude could
*read* your entries in another program; the matching and the posting would still happen
outside the app. You want to go from approved entries to Jira worklogs inside the app.

That needs two things earlier decisions ruled out: calling an AI and changing data in
another system. Both are allowed here only within the limits below.

## Decisions

### Claude proposes, you decide, the app posts

- Every Claude call and every post follows a click. Nothing is scheduled or runs in the
  background.
- Claude has no tools, never sees the Jira token, email or site, and cannot reach Jira.
- Claude returns entry ids and never a time. Dates, start times and durations come from
  your approved entries. Its answer is untrusted input, checked before you see it.
- The flow also works without Claude, by choosing tickets by hand.

### Claude runs as `claude.exe` (decisions A–C)

- The app starts the installed Claude Code program with `-p` and your own login, under the
  rules ADR-0013 sets for Git: a real `.exe` found by path, no shell, no console window, a
  timeout, an output cap and an environment allowlist. `ANTHROPIC_API_KEY` is not passed on.
- It is the **second and only other** external program. ADR-0009's rule becomes: `git.exe`
  for collecting, `claude.exe` for drafting, nothing else.
- What is sent is listed in §4 of the proposal. Window titles, app names and sessions are
  never sent.
- **Only your subscription is used.** Keeping `ANTHROPIC_API_KEY` out of the environment is
  not enough: Claude Code also takes a key from the `env` block of its own `settings.json`
  (seen with 2.1.351) or from an `apiKeyHelper`, and its documentation says that
  `--safe-mode` leaves authentication as it is. So every draft asks
  `claude auth status` first and is refused, with nothing sent, unless `authMethod` is
  `claude.ai` or `oauth_token`. An unknown method is refused too.
- **The whole process tree ends.** The program starts suspended, joins a Windows job object
  and is then resumed, so nothing it starts can be outside the job. Timeout, cancel, too
  much output, normal exit and a crash of the app all close the job. This needs Win32 calls,
  so `worklog-drafting` denies `unsafe` except in the one module that makes them.
- `DISABLE_AUTOUPDATER=1` is set, because an update started by the run would be cut off.
- The run folder is `claude-work` beside the database. It must be empty, because Claude Code
  reads project settings from the folder it starts in; the app refuses to run otherwise.
- The program must report `… (Claude Code)` as its version. The path from Settings must be
  an absolute path to a `claude.exe`, and a model name starts with a letter or digit, so
  neither can add an argument.
- Of Claude's own messages only the documented usage-limit ones ("You've hit your … limit")
  are shown. Any other failure text could quote the input and is replaced by a fixed
  message. No error, log or `Debug` text of the runner holds input or answer.
- The path and model are two keys of the `settings` table; no migration.
- `CLAUDE_CONFIG_DIR` and `NODE_EXTRA_CA_CERTS` are not passed on. Someone who uses them
  sees "not signed in", or a failed run.

### Reading and writing are separate types

- `worklog-http` keeps `HttpClient` with `GET` only. `WriteClient` (`POST`, `DELETE`) is a
  separate trait with its own implementation, `UreqWriteClient`; no type implements both.
  The GitHub and GitLab connectors take an `HttpClient`, so they cannot write. A test
  checks that their sources never name the writing client.
- Writes never follow a redirect (it is an error), are never retried by the client, and
  each uses a new connection, so a stale one cannot leave the outcome unclear.
- How a request signs in is a value, `Auth`: `Bearer` for GitHub and GitLab, sent as
  before, and `Basic` for Jira. Every buffer holding the token is zeroed, the header is
  marked sensitive, and `Debug` shows neither token nor user name.
- The rest of ADR-0009 holds for both: `https` only, the Windows certificate store, no way
  to skip verification, no tokens, bodies or query strings in logs.
- ADR-0009's rule becomes: the GitHub, GitLab and Git connectors are read-only; the Jira
  connector writes worklogs, and nothing else, after you confirm (decisions F and G).

### The Jira connection

- One Jira Cloud site, `<name>.atlassian.net`. Other hosts are refused, so a token cannot
  go to a mistyped address. The token is stored as `WorklogAssistant/jira/<site>`
  (ADR-0012).
- Tokens **with scopes** use `https://api.atlassian.com/ex/jira/{cloudId}`, tokens
  without use the site. The app cannot tell them apart, so you say which it is. A token
  without scopes gets a warning: it can do everything you can.
- The scopes needed are `read:jira-user` and `read:jira-work`, and `write:jira-work` to
  post. The access check only reads, so a missing `write:jira-work` shows with the first
  worklog, which is then not logged.
- The cloud ID comes from `https://<site>/_edge/tenant_info`, asked **without** the token.
  Atlassian documents it in a support article only, so the ID is kept once found and can
  be entered by hand.
- **Signing in comes first.** Jira also answers ticket requests anonymously, so a rejected
  token could look like an empty list. `GET /rest/api/3/myself` must succeed before any
  ticket request.
- A 401 says the token may have expired. After a successful sign-in with a scoped token, a
  401 is reported as the missing scope instead.
- The app holds **one** connection (migration 0010). Its row and its token change together
  inside one write transaction: a failed add leaves neither, a failed replacement puts the
  earlier token back, and a removal deletes the token first. A token left by a crash while
  connecting is deleted when the Jira panel opens.
- A replacement token must belong to the same Atlassian account. It may be of the other
  kind, so a token without scopes can be exchanged for one with scopes.
- Connecting runs the access check at once. A missing scope is reported and does not stop
  the connection; a rejected sign-in stores nothing.
- Removing the connection keeps the worklog history. Each worklog stores its site, because
  the link to the connection is cleared.
- The email address is stored in the database and shown in Sources, but never logged.
- Ticket lists hold at most 200 tickets and say when there are more. Only summary, type,
  status and parent are requested; descriptions, comments and people are not.
- Errors are written by the app and never quote Jira's response.
- Rate limits and retries follow the GitHub connector, for `GET` only. Of a `POST` or
  `DELETE` only a 429 is waited out and sent again: with it Jira says that it did nothing.

### Drafting rules (`worklog-drafting`)

- Outside the runner (`claude.rs`, `process.rs`) the crate is pure, and it has its own
  ticket type. `worklog-exporter` is its only workspace dependency; it links neither `worklog-jira` nor `worklog-http`. `worklog-credentials` is linked through
  `worklog-exporter` and `worklog-storage`, which stores credential *names*; the crate
  cannot name it. A test checks all three.
- The JSON for Claude is written from its own types, so a new field in the export never
  reaches Claude by itself. Over 256 KiB or 200 tickets is an error, never a cut.
- With **Include development titles**, only commits and pull or merge requests of yours are
  sent, with title and source branch. Reviews, approvals and comments are left out: they
  carry the title of a request that may be someone else's.
- **A known key decides.** An entry whose linked work names exactly one ticket goes to that
  ticket, also when Claude left it out or called it unmatched. When that ticket is not in
  the list the entry is unmatched; Claude's other choice is never used. Two or more keys
  decide nothing. You can override any of this by hand.
- Without a comment from Claude, a row starts with your notes.
- A row under one minute **after** rounding cannot be posted, so 30 seconds counts as one
  minute.
- **The UTC offset of an entry is not in the export format**, which gives offsets per day in
  the current zone. `document_with_offsets_from_store` returns them beside the document, from
  the same snapshot; the format and its golden files do not change. An entry stores the
  offset at the start of its day. When it was decided in the current zone, the offset at the
  entry's own start is used, so a start after a daylight-saving change is right. For an
  entry from another zone the stored offset is used; on a daylight-saving day there the
  clock time can be an hour off, but the instant is always exact.

### The Log to Jira dialog

- **What you see is what is sent.** Preparing a draft writes the JSON once, and the dialog
  shows that text. Drafting names it by an id and sends those same bytes. Switching the
  development titles writes a new text under a new id, and an old id is refused.
- The entries, the tickets and the draft live in memory only, for one draft at a time, and
  are dropped when the dialog closes. Neither Claude's plan nor the ticket list is stored.
- No database connection is open during a Jira request or a Claude run. Jira is not asked
  when the range has no approved entries.
- Tickets named by your work but missing from the list are fetched by key. One that Jira
  does not show to your account is reported and the draft goes on; any other failure stops
  it. A ticket that was **moved** is listed under its new key, and the old key in your work
  counts as the new one, so it still decides.
- **Cancelling counts from the click**, also while the app is still looking for
  `claude.exe` or asking for its login: then nothing is sent. Going on without Claude or
  closing the dialog ends a run too, and an answer that arrives later is ignored.
- The first draft with Claude needs a tick that you may send this work data. The tick and
  the titles switch are remembered on this machine in the web view's storage, like the
  switch of the export; they are preferences, and the click is what sends.
- A ticket is chosen in a list that opens, not in a native select: there, an arrow key
  would already move entries and merge rows.
- Logs hold counts and durations only.

### Never posting twice

A worklog is saved before it is sent. After a timeout, a lost connection or a 5xx its state
is `unknown`, and it is never resent automatically; a random post id stored with the
worklog in Jira lets you check (§6 of the proposal).

- **The dialog names rows; the app knows them.** A post brings the draft's id, and for each
  row its date, ticket and comment. Start, time and entries come from the open draft. Every
  row is checked before the first is sent.
- **An entry is in at most one live worklog** (`pending`, `posted` or `unknown`), checked in
  the transaction that saves the worklog, together with its approval: an entry that was
  reopened, or approved again, since the draft is refused. Logged entries are left out of
  later drafts.
- An entry that was logged, reopened and then split becomes new entries, which are not
  marked as logged. The warning below still shows the time.
- One batch or check runs at a time, so a second click sends nothing. A batch ends early
  after an answer that the rest would share (401, 403, a missing scope, a rate limit, no
  connection), after the first `unknown`, and when you stop it.
- "Not there" needs the complete list of the ticket's worklogs, and at least one minute
  since the worklog was sent. Any error of the check leaves the state as it was.
- The check works only while the site the worklog went to is connected.
- A worklog whose answer could not be saved stays `pending`, which locks it like `unknown`.
- **Before you confirm**, the app looks for time you already have on the same tickets and
  days, logged by hand or by the app, and shows it. When that fails it says so and you can
  still post.
- **Nobody gets an email**: worklogs are sent with `notifyUsers=false` (decided in 13.6).
  Jira adjusts the remaining estimate itself (decision H).

### Removing a posted worklog (decision G)

- **Only what the app posted.** A removal names the app's own row, never a ticket or an id
  of Jira, and the row must be `posted` with the id Jira gave. The site the worklog went to
  must be connected; the connection's row id is not enough, as SQLite uses it again.
- One at a time, after a question that names the ticket, date, time, site and the other
  entries in the worklog. It is on the entry in Review, not in the result of a batch: there
  the draft is still open, and its rows could be posted again by habit.
- **Marked before it is sent**, like posting. The worklog becomes `unknown` and keeps Jira's
  id, so its entries stay locked through a timeout, a 5xx or a crash. **Check in Jira** then
  looks for the id in the complete list: not there means `removed`, there means `posted`
  again, but the latter only a minute after the request, as Jira may still be working on it.
- **A 404 alone is not "gone".** Jira also answers it when time tracking is off or the
  ticket is hidden. Only when the complete list can be read and lacks the worklog does it
  count as removed, and the app says that it may have been moved to another ticket, where it
  would still be. Otherwise it stays `posted`.
- An id that is not a number is refused, because the same address without an id removes
  several worklogs at once.
- `notifyUsers=false` and Jira's own estimate adjustment, as for posting. The request goes
  through the same sending code: only a 429 is sent again.
- Posting, checking and removing share one guard, so a second click sends nothing.
- A worklog can be removed only while one of its entries still exists. If all of them were
  split or deleted, no mark is left, and it is removed in Jira itself.

### The MCP server is paused (decision J)

Stage 11 stops after 11.2. `worklog-mcp` stays as it is, as a library without a program.

*Update 2026-12-21:* the pause ended with Stage 13. Stage 11.3 added the program (ADR-0021).
It stays read-only and does not read the Jira tables; only the app writes to Jira.

## Consequences

- Work data leaves the machine in two new ways, to Anthropic and to Jira, each time because you asked for it.
- `worklog-jira` adds worklogs, removes one by its id, and changes nothing else; a test in
  the crate enforces this and must be changed deliberately for anything more.
- The app deletes data in another system. Nothing in Jira brings a removed worklog back, but
  its entries stay in the app and can be logged again.
- A worklog moved to another ticket in Jira looks gone to the app. Its time could then be
  logged twice, which is why the app says so.
- A site reached only through its own domain or on Atlassian's government cloud cannot be
  connected.
- Jira credentials are not evidence sources, so `orphaned_credentials` skips them; the Jira
  connection cleans up its own.
- Schema 10: `worklog-mcp` must be rebuilt together with the app, and an older build of
  the app refuses the upgraded database.
- Giving the app to other people needs another look at Claude's terms: this design relies
  on your own login on your own machine.
