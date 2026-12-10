# ADR-0013: Local Git collector

- Status: Accepted
- Date: 2026-12-08
- Builds on: ADR-0008 (evidence model), ADR-0009 (Git safety), ADR-0010/0011 (storage
  and provenance)

## Context

Stage 4 collects your commits from local repositories into the evidence store, with a
minimal desktop UI to configure it. It must never change a repository or Git
configuration, never run a program a repository configures, never read source code, and
never store another developer's commit.

## Decisions

### Crate

`crates/worklog-git` depends on `worklog-core`, `worklog-evidence` and `worklog-storage`,
plus `chrono`, `serde`, `serde_json`, `sha2`, `thiserror` and `tracing`. No new external
dependency. `unsafe` is forbidden.

| Module | Role |
|---|---|
| `runner` | Locates and runs `git.exe` (below). |
| `discovery` | Bounded folder walk; no Git. |
| `inspect` | Location, worktrees, HEADs, remotes, root commits, identities. |
| `collect` | Two-pass commit reading and output parsing. |
| `sync` | One sync run into storage; exclude/forget helpers. |

### Running Git

- **Locating Git:** `Git::locate` takes a configured absolute path, or the first
  `git.exe` in an **absolute** `PATH` entry. Relative entries and the current directory
  are never searched. The program must be named `git.exe`, report `git version …`, and
  be 2.31 or newer (needed for `rev-parse --path-format`).
- **Process:**
  - started directly with an argument array, never through a shell;
  - `CREATE_NO_WINDOW`;
  - stdin piped only for commands that read hashes from it, otherwise null;
  - a timeout (120 s per call, 15 s for `--version`), after which Git is killed;
  - a stdout cap (64 MiB per call), after which Git is killed;
  - stderr capped at 64 KiB, used only to classify the error and never shown or stored.
- **Environment:** cleared, then rebuilt from an allowlist (`SystemRoot`, `windir`,
  `PATH`, `TEMP`, `TMP`, `HOME`, `USERPROFILE`, `HOMEDRIVE`, `HOMEPATH`, `APPDATA`,
  `LOCALAPPDATA`, `ProgramData`, `XDG_CONFIG_HOME`). This keeps `GIT_DIR`,
  `GIT_EXTERNAL_DIFF`, `GIT_CONFIG_*` and other variables of the app's own environment
  away from Git. Always set: `GIT_TERMINAL_PROMPT=0`, `GIT_OPTIONAL_LOCKS=0`,
  `GIT_NO_REPLACE_OBJECTS=1`, `GIT_PAGER=` and `LC_ALL=C`/`LANGUAGE=C` (English messages,
  for error classification).
- **Every call** passes `--no-pager` and these `-c` overrides:

  | Setting | Effect |
  |---|---|
  | `core.fsmonitor=false`, `core.untrackedCache=false` | Disable the fsmonitor hook and the untracked cache. |
  | `core.quotepath=false`, `i18n.logOutputEncoding=UTF-8` | Paths and messages arrive as UTF-8. |
  | `log.showSignature=false` | No signature verification: no `gpg.program` runs. |
  | `log.showRoot=true`, `log.mailmap=false` | Output stays independent of repository settings. |
  | `diff.external=`, `diff.algorithm=myers`, `diff.renames=false`, `diff.relative=false` | No external diff; stable line counts. |
  | `color.ui=false` | No colour codes. |
  | `credential.helper=` | No credential helper. |
  | `protocol.allow=never` | No transport at all, so no network. |
  | `gc.auto=0`, `maintenance.auto=false` | No automatic housekeeping. |

- **The only commands that can be built** (enum `GitCommand`, fixed arguments):

  | Command | Arguments after the common prefix |
  |---|---|
  | Version | `--version` |
  | Location | `rev-parse --path-format=absolute --show-toplevel --absolute-git-dir --git-common-dir --is-bare-repository` |
  | Global identities | `config -z --global --get-all user.email` |
  | Repository identities | `config -z --show-scope --get-all user.email` |
  | Remotes | `config -z --get-regexp ^remote\..*\.url$` |
  | Worktrees | `worktree list --porcelain -z` |
  | Root commits | `rev-list --max-parents=0 --exclude=refs/stash --exclude=refs/notes/* --exclude=refs/original/* --all` |
  | Tips | `rev-list --no-walk <same excludes> --all` |
  | Authors (pass 1) | `log -z --source --no-color --no-notes --no-show-signature --format=%H%x1f%S%x1f%ae --ignore-missing --stdin <excludes> --all`, with `^<known tip>` lines on stdin |
  | Details (pass 2) | `log -z --no-walk=unsorted --stdin --no-color --no-notes --no-show-signature --no-ext-diff --no-textconv --no-renames --no-relative --diff-merges=off --diff-algorithm=myers --root --numstat --format=%x1e%H%x1f%P%x1f%at%x1f%ct%x1f%ae%x1f%an%x1f%ce%x1f%cn%x1f%s%x1f%b`, with your commit hashes on stdin |

  This amends ADR-0009 in two ways:
  - `--no-ext-diff` and `--no-textconv` are passed to the one command that can diff
    (Details); the other commands do not accept them.
  - `config --show-scope` and `--version` are added to the allowed reads.

  `remote` and `symbolic-ref` are not needed: `config` and `worktree list` cover them.
- **Errors:** an exit failure is classified from Git's English stderr as dubious ownership,
  not a repository, corrupt, or other. Each class has a fixed, actionable message.
  `safe.directory` is never added; the message tells you how to fix it yourself.
  Config exit code 1 ("no such key") is an empty result.

### Discovery

- **Scan roots:** walked to depth 4, with at most 50,000 folders per sync. The report says
  when the limit was hit.
- **Never entered:**
  - `.git` itself;
  - symbolic links and junctions (counted as skipped; a configured root is scanned even if
    it is a link, because you chose it);
  - excluded names, compared case-insensitively: `node_modules`, `target`, `dist`,
    `build`, `.venv`, `venv`, `__pycache__`, `.gradle`, `.next`, `.cache`, `AppData` and
    `$Recycle.Bin`.
- **Candidates:**
  - A folder with a `.git` directory or `.git` file (not a link) is a candidate.
  - The walk continues inside it, so nested repositories and submodules are found.
  - Manual repositories are added as candidates. A missing folder, or one without
    `.git`, gets an actionable error.
- **Locating:**
  - A candidate must be the top level of a worktree, compared after canonicalisation (8.3
    short names and case).
  - Candidates are grouped by their common Git directory: a repository with several
    worktrees is **one** clone, identified by its main worktree.
  - For the main worktree, its own folder is used. Inside a submodule, `worktree list`
    reports `.git/modules/…` as the main worktree, so that report is not used for it.
  - A submodule or nested repository is a separate clone.
- **Remotes:**
  - Every remote's first URL is normalised by `RemoteRepositoryKey` (ADR-0008), which
    keeps non-default ports and drops credentials.
  - Local-path and `file://` remotes are listed by name only, as not-a-remote.
  - Raw URLs are never logged or stored.
- **Forks:** two clones that share root commits but no remote get a
  `CodebaseSuggestion` only. Repositories are never merged by root commit.

### Identities

| Source | New address | Notes |
|---|---|---|
| Global Git config (`--global`, including its `includeIf`) | on | |
| Repository config (`local`/`worktree` scope) | **off** | A `.git/config` travels with copied folders and test projects. The real-data check found a placeholder (`…@test.com`) this way. You switch it on in the UI. |
| GitHub no-reply (id + login entered by you) | on | Both formats (ADR-0008). No GitHub API call. |
| Manual | on | Adding an existing address yourself switches it on. |
| System / command scope | ignored | |

- One row per address, with all its sources.
- Rediscovery never changes a setting you chose.
- Removing an address deletes only the sources you added; a discovered address can only
  be switched off.
- Switching an address off stops future collection only. Stored commits are kept.

### Collection

- **Pass 1** walks every ref and worktree HEAD not reachable from the known tips. It reads
  only hash, ref (`%S`) and **author** email. Commits whose author is not an enabled
  identity are dropped immediately; their messages and files are never read. The committer
  never counts.
- **Pass 2** reads details for your commits only, 500 per call:
  - parents;
  - author and committer times (separate instants, never a duration);
  - your author name;
  - committer (below);
  - subject;
  - body, only through `RetentionSettings::admit_body` (off by default);
  - per-file `--numstat` (binary files have `null` counts).
- **Merges:** have no file list (`--diff-merges=off`), because changes merged in are not
  the merge author's work.
- **Never read:** diffs and file contents.
- **Committer:**
  - When the committer email is one of your enabled identities, the committer is recorded
    as `Committer::Me { name, email }`.
  - Otherwise the committer is `Committer::Other`, with no name and no email.
- **Model change:** `CommitAttributes` gains optional `authorName` and `committer`. Both
  are skipped when absent, so commit revisions stored before Stage 4 keep their canonical
  form and hash. This is tested against the old pinned hash, and
  `REVISION_FORMAT_VERSION` stays 1. Their privacy classes are listed with the commit
  fields.

### Incremental sync and storage

- **One run per sync:** `sync_local_git` starts one run of the single local Git source.
- **Per repository:**
  1. upsert the clone (an excluded remote excludes it, ADR-0010);
  2. skip it entirely if excluded;
  3. otherwise collect and `record_commit` each commit with a `CloneSighting`
     (clone + ref + time).
- **Deduplication and provenance:** storage deduplicates (ADR-0010/0011). One commit seen
  in several clones is one item and one revision, with one sighting per clone and ref.
- **Cursor** (`sync_cursors`, scope `clone:<id>`): JSON holding the tips read **before** the
  walk, the clone's row id, and a SHA-256 fingerprint of your enabled addresses and the
  body setting. Rules:
  - It is written only after every commit of the clone is stored. A failure leaves it, so
    the next sync repeats rather than skips.
  - A changed fingerprint, a re-created clone row (forget, then re-found), or a stale or
    unknown cursor means collecting that clone from scratch. Storage makes that free of
    duplicates.
  - Tips that no longer exist are ignored (`--ignore-missing`).
- **Sightings:**
  - A sighting is the ref the commit was first reached from in the walk that collected
    it (`refs/heads/x`, `HEAD`, `worktrees/<name>/HEAD`, `refs/remotes/…`).
  - Later syncs walk only new commits, so a commit later merged into another branch does
    not gain a sighting for it.
  - A from-scratch sync (fingerprint change) records current refs again.
- **Status:** `git_repositories` holds per-folder sync metadata: state, actionable error,
  HEAD, worktree count, commits added, last sync, last success. Repositories no longer
  found are marked `missing`; their evidence is kept.
- **Removal:**
  - Excluding or forgetting goes through `exclude_repository` / `forget_repository`,
    which use the ADR-0010 purges and also reset the clone's cursor.
  - Removing a scan root or manual repository changes configuration only.
- **Run status:** `ok`, or `partial` with `repositories_failed` when any repository could
  not be read. Database failures fail the run.

### Migration 0004

Adds tables only (single transaction, verified backup first, ADR-0010):

| Table | Kind |
|---|---|
| `git_scan_roots` | Configuration |
| `git_manual_repositories` | Configuration |
| `git_identities` | Configuration |
| `evidence_settings` | Configuration |
| `git_repositories` | Sync metadata |

No existing table is altered. JSON Export v1.0 is unchanged.

### Desktop

- A collapsed **Local Git repositories** panel holds:
  - Git path and version;
  - Sync now;
  - repositories with state, HEAD, worktrees, errors, Exclude and Forget;
  - scan roots and manual repositories (text field or native folder picker; the path must
    be absolute and exist);
  - identities: toggle, add an email, add GitHub no-reply addresses.
- Commands run on blocking workers with their own connection. Sync Now does not touch
  the tracker, so it works whether or not tracking is running. One sync at a time.
- No evidence dashboard, scheduling, provider or credential UI.

### Credential follow-up (from ADR-0012)

`remove_evidence_source` deletes the token first, then the row. If the database then
fails:
- the connection stays listed;
- `connection_secret` returns `None` (no error);
- `orphaned_credentials` is empty;
- a retry once the database works completes the removal.

This is tested, as is removing a connection whose token was already deleted outside the
app. **Requirement for the provider-connection stage:** the UI must show such a
connection as "token missing" with two actions, **remove again** and **enter a new
token**, and must not treat it as an error state that blocks other connections.

## Consequences

- Collecting cannot run a program configured by a repository, write to it, or use the
  network.
  - A hostile-repository test configures fsmonitor, pagers, external diff, textconv, diff
    drivers, clean/smudge/process filters, hooks, ssh, askpass, credential helper,
    alternate refs, gpg and auto-gc.
  - A control run shows normal Git does execute several of these.
  - Two syncs execute none, and every file under the repository, `.git` included, stays
    byte-for-byte equal.
- Other developers' commits never reach storage. Not even their subjects or file lists
  are read.
- Known limitations:
  - Abandoned detached-HEAD commits are not collected (ADR-0009).
  - A commit's sightings reflect the ref it was first reached from.
  - Git for Windows' `cmd\git.exe` launcher may leave its child running briefly after a
    timeout kill, until the closed pipes end it.
- Real-data check (scratchpad copy of the live database, `Documents\projects`):
  - v1 to v4 upgrade with backup;
  - 71 repositories (1 unreadable: a `.git` folder with only `objects`), 43,511 commits
    walked, 6,846 of yours stored;
  - the second sync walked 0;
  - the v1 tables are byte-identical.
