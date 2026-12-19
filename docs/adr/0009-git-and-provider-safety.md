# ADR-0009: Git and provider safety

- Status: Accepted
- Date: 2026-12-08
- Amended by: ADR-0022 (a Jira connector that may write worklogs; `claude.exe` as a second
  external program)

## Context

Phase 3.5 reads local Git repositories and calls the GitHub and GitLab REST APIs. Both
touch things the app must never damage or leak: your repositories and Git configuration,
your tokens, other people's data, and your network and certificate settings.

The Stage 0 spike (2026-12-08) settled the HTTP client and TLS approach; its findings are
recorded here. The evidence model is in ADR-0008.

## Decisions

### No CLI at runtime

- The app never runs `gh` or `glab`. It never reads their configuration or login state
  (for example `%APPDATA%\glab-cli\config.yml`), Git credential helpers, Git Credential
  Manager, or `GITHUB_TOKEN`, `GITLAB_TOKEN` or `GH_*` variables.
- Logging in or out of either CLI, or uninstalling it, has no effect on the app. Nothing
  installs a CLI.
- The build and tests must pass on a machine without `gh` or `glab`.
- `glab api …` may be used **by hand** during development to compare results with a
  sync. It is never used in code, tests or builds.

### Running Git

- `git.exe` is the only external program. *(ADR-0022 adds `claude.exe`, for drafting only.)*
  - It is found once by absolute path (PATH, or a path set in settings), confirmed with
    `--version`, and shown in settings.
  - It is run directly, never through a shell, without a console window, with a timeout
    and an output cap.
- Every call sets `GIT_TERMINAL_PROMPT=0` and `GIT_OPTIONAL_LOCKS=0`, and passes
  `--no-pager`, `--no-ext-diff`, `--no-textconv` and
  `-c core.fsmonitor=false -c core.quotepath=false -c i18n.logOutputEncoding=UTF-8`.
- **Allowed subcommands:** `rev-parse`, `config --get/--get-all/--get-regexp`, `remote`,
  `symbolic-ref`, `for-each-ref`, `worktree list --porcelain`, `rev-list`, `log`.
- **Never run:** `status`, `fetch`, `pull`, `gc`, or anything that writes, uses the
  network or runs hooks.
- The app never changes Git configuration, global or local. A repository Git refuses with
  "dubious ownership" is reported as unreadable, and `safe.directory` is never added.
- Commits are read with
  `--exclude=refs/stash --exclude=refs/notes/* --exclude=refs/original/* --all --not <known tips>`.
  - `--exclude` must come before `--all`.
  - `--all` covers every ref plus the HEAD of **every worktree**.
  - Stage 0 confirmed this on Git 2.47.1: commits on a detached HEAD in the main worktree
    and in an additional worktree are included, while stash and abandoned detached
    commits are not.
- **Documented limitation:** a commit made on a detached HEAD and abandoned before a sync
  is unreachable and is not collected. The reflog is not read, because it also holds
  replaced versions of amended and rebased commits. Stage 4 adds integration tests for
  both cases.
- Stored per commit: hashes, parents, your author email, author and committer times,
  subject, body only under ADR-0008's body rule, changed paths and line counts. Never
  diffs or file contents.
- A stage 4 hostile-repository test checks that `.git` is byte-for-byte unchanged, and
  that no `core.fsmonitor`, pager, `diff.external` or textconv program runs.
- *Implemented and amended by ADR-0013:* the exact commands and `-c` overrides, an
  environment allowlist, `config --show-scope` and `--version` as allowed reads, and
  `--no-ext-diff`/`--no-textconv` on the one command that can diff.

### Credentials

- Tokens are entered in the app's own password field and sent once to a Rust command,
  which checks them and saves them as a generic credential in Windows Credential Manager
  under `WorklogAssistant/<provider>/<connection-id>`, for this Windows user on this
  machine only.
- Tokens never return to the webview. They never appear in the database (only the
  credential name is stored), logs, errors, exports or command output.
- Implemented in ADR-0012 (`worklog-credentials`).

### Minimum permissions

- **GitHub:** a fine-grained personal access token limited to selected repositories, with
  **Metadata: Read** and **Pull requests: Read**.
  - Classic tokens need `repo`, which also grants write access, so the app warns when one
    is used.
  - **Before the GitHub connector is implemented**, each endpoint's required permission is
    verified live with a fine-grained token, using the `X-Accepted-GitHub-Permissions`
    header. Stage 0 checked this against the docs only.
    - **Stage 6:** each endpoint was checked against GitHub's REST reference again
      (ADR-0015). The live check needs a real token, which only the user enters, so the
      app provides **Check access**: it calls every endpoint the sync uses and shows the
      accepted permission per endpoint. Running it once with a minimal token is the
      remaining confirmation.
  - A missing permission (403 "Resource not accessible by personal access token") becomes
    an explicit, actionable error naming the permission. It is never treated as empty
    evidence.
  - A 404 on a private repository is reported as "not visible to this token".
  - Search silently omits repositories the token cannot see, which the UI states.
- **GitLab:** a personal access token with **`read_api`** only.
  - When it is added, `/personal_access_tokens/self` is read, and the app warns if the
    token has `api` or any write scope.
  - The app never reuses another tool's token. Stage 0 found that this machine's `glab`
    token has write scopes (`api`, `write_repository`, `write_registry`).
  - **Stage 7:** a token whose listed scopes have neither `read_api` nor `api` is refused
    when added; a 403 `insufficient_scope` names `read_api`. Endpoints were checked
    against the GitLab REST documentation; **Check access** is the live confirmation
    with your own token (ADR-0016).

### HTTP client, TLS and proxies

- **Client:** `ureq` 3.6.0, pinned to exactly that version (`=3.6.0`) when the HTTP crate
  is created, with the `platform-verifier` feature, so certificates are checked against
  the Windows certificate store.
- **Custom CA:** an extra CA certificate file (PEM) can be added per connection on top of
  the Windows roots.
  - This needs a small connector built on ureq's `unversioned::transport` API, which
    follows no semver guarantee.
  - The connector stays isolated in one module and is covered by tests (trusted through
    the extra root, still reaching public hosts, rejected without it, plus the negative
    cases below), so a ureq upgrade cannot change behaviour silently.
- **No option to skip certificate verification**, anywhere. Untrusted, wrong-host and
  expired certificates must fail with a certificate error; Stage 0 verified all three.
- **Proxy order:**
  1. a proxy set explicitly on the connection;
  2. `HTTPS_PROXY`/`ALL_PROXY` with `NO_PROXY`;
  3. the static Windows proxy.
  - Proxy passwords are never logged.
  - ureq's Windows proxy support reads only `ProxyEnable` and `ProxyServer`. It ignores
    the bypass list, PAC scripts and auto-detect, and misreads per-protocol strings. So
    the app parses the static proxy and its bypass list itself.
  - PAC and auto-detect are not supported; the user sets the proxy explicitly instead.
- **Stage 6 status:** `worklog-http` implements the pinned client, the platform
  verifier, HTTPS-only and environment proxies (`HTTPS_PROXY`/`ALL_PROXY`/`HTTP_PROXY`
  with `NO_PROXY`). **Not yet implemented:** the per-connection proxy, the parsed static
  Windows proxy and the per-connection extra CA file. They remain required before
  release. Until then a company proxy must be set through the environment, and a
  company CA must be in the Windows store.
- **Verification gaps recorded from Stage 0:**
  - **S2:** a CA installed in the Windows store, rather than supplied as a file, was not
    tested live (skipped by decision). It is to be confirmed on a machine that already
    trusts a company CA.
  - **S6:** the live Windows system proxy was not tested, because this machine has none.
    It is required before release.
  - **Clean machine:** the `aws-lc-sys` native build (cmake, nasm) must be confirmed on a
    clean build machine.

### Provider behaviour

- All connectors are read-only and use only GET. *(ADR-0022: still true for GitHub and
  GitLab, which have no writing client; the Jira connector may add and remove worklogs.)*
- Requests go one at a time.
  - The client honours `retry-after`, waits for `x-ratelimit-reset` when the remaining
    quota is 0, and treats any 429 as "wait" with backoff.
  - 5xx responses are retried three times, then the run fails and no cursor moves.
- Logs contain URLs without query strings, and never response bodies or tokens.
- **GitLab fields that depend on the version or tier are handled explicitly:**
  - Capabilities come from `GET /metadata`, never from assumptions.
  - On 19.5.8-ee it returns `version` and `enterprise`, but **no `plan`**, so `plan`
    is optional.
  - `approved_by[].approved_at` is used when present.
  - An approval with neither a system note nor `approved_at` has no time. It does not
    become an approval item, because every stored item has an occurrence time
    (ADR-0008). Stage 7 decides how it is shown, without inventing a time.
  - `approved_by_ids[]` (or `approved_by_usernames[]`) is probed at runtime and switched
    off for that instance if rejected or ignored. **Stage 7:** not used; approvals are
    read per merge request instead (ADR-0016).
  - Approval history from system notes is used only after its wording has been checked
    against the instance. **Stage 7:** confirmed per instance when an approver in the
    approval state has a matching note (ADR-0016). Approvals with neither are counted
    and reported as "without time", never stored.
  - A missing field is recorded as unavailable, never guessed.
- The base URL is set per GitLab connection, must be `https`, and nothing defaults to
  `gitlab.com`.

## Consequences

- Collecting evidence can never modify a repository, Git configuration, the certificate
  store or Windows settings.
- A misconfigured token produces an explicit error, not quietly incomplete evidence.
- Company networks with PAC-only proxies need an explicit proxy setting.
- Upgrading `ureq` is a deliberate change that must rerun the TLS connector tests.
