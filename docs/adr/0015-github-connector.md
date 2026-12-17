# ADR-0015: GitHub connector

- Status: Accepted
- Date: 2026-12-09
- Builds on: ADR-0008 (evidence model), ADR-0009 (provider safety), ADR-0010 (storage),
  ADR-0011 (provenance), ADR-0012 (credentials), ADR-0014 (project mapping)

## Context

Stage 6 collects pull-request work from github.com: pull requests and who wrote them,
your submitted reviews, your review and conversation comments, and review requests. It
must keep four things apart: being asked to review, submitting a review, commenting, and
authoring a pull request. Being asked to review is never review work. Timestamps are
events, never durations.

## Decisions

### Crates

- **`worklog-http`:** the one HTTPS client (`ureq` `=3.6.0`, `platform-verifier`).
  - It allows HTTPS only and does not turn non-2xx statuses into errors.
  - Redirects are limited to five, and the `Authorization` header follows a redirect only
    to the same host.
  - The global timeout is 30 s and the body limit is 16 MiB.
  - It reads the proxy from `HTTPS_PROXY`/`ALL_PROXY`/`HTTP_PROXY` with `NO_PROXY`.
  - The bearer header is built in a zeroizing buffer and marked sensitive.
  - The `HttpClient` trait lets tests script every response.
- **`worklog-github`:**
  - `GitHubApi`: GET only, rate limits, retries and pagination.
  - `convert`: GitHub JSON to evidence revisions.
  - `sync_github`.
  - `check_token`, `visible_repositories` and `check_access`, used to set up a
    connection.
  - It never runs `gh` and never reads another tool's credentials.

### Endpoints and permissions

All requests are `GET https://api.github.com/…` with `X-GitHub-Api-Version: 2022-11-28`.

| Endpoint | Used for | Fine-grained permission (GitHub docs) |
|---|---|---|
| `GET /user` | Who the token belongs to; checked again at each sync | none |
| `GET /user/repos` | Choosing repositories | Metadata: Read |
| `GET /repos/{o}/{r}` | Id, current name, fork parent | Metadata: Read |
| `GET /repos/{o}/{r}/pulls?state=all&sort=updated&direction=desc` | Pull requests updated since the cursor | Pull requests: Read |
| `GET …/pulls/{n}/reviews` | Submitted reviews | Pull requests: Read |
| `GET …/pulls/{n}/comments` | Comments on the diff | Pull requests: Read |
| `GET …/issues/{n}/comments` | Conversation comments | Issues: Read **or** Pull requests: Read |
| `GET …/issues/{n}/timeline` | Review requested or removed | Issues: Read **or** Pull requests: Read |
| `GET …/pulls/{n}/commits` | Which of the PR's commits are yours | Pull requests: Read |

**Minimum:** a fine-grained token limited to the chosen repositories, with
**Pull requests: Read**. Metadata: Read is added automatically. This is consistent with
ADR-0009.

**Verification:**
- Each row was checked against GitHub's REST reference.
- Live verification needs a real token, which only you may enter, so the app ships
  **Check access**. It calls each endpoint once (`per_page=1`) for a chosen repository and
  shows, per endpoint, whether it is allowed and the permission named in GitHub's
  `X-Accepted-GitHub-Permissions` header.
- Unauthenticated requests do not carry that header (Stage 0 spike), so this is the
  confirmation step.

**Errors:**

| Response | Result |
|---|---|
| 401 | "token rejected" |
| 403 naming a permission | Names the permission in words (from the header) |
| 403 with SAML SSO | Says to authorise the token for the organisation |
| 404 or 410 on a repository | "not visible to this token", with how to grant repository access |

- A missing permission never reads as "no activity".
- When `/user` is a different account, the sync stops with `account_mismatch`.

### What is collected

| Item | Kept when | Uid |
|---|---|---|
| Pull request | You wrote it, or it has a kept item below, or this connection already observes it | `github:pull_request:<id>` |
| Review | **Yours** and submitted (pending reviews are not reviews) | `github:review:<id>` |
| Diff comment | **Yours** | `github:review_comment:<id>` |
| Conversation comment | **Yours** | `github:issue_comment:<id>` (new, kind `review_comment`) |
| Review request | It asks **you**, or **you** made it; requests to teams are skipped | `github:review_request:<timeline event id>` |

- Conversation comments get their own uid prefix because GitHub's issue-comment and
  review-comment ids are different sequences. ADR-0008 is amended accordingly.
- Each item's repository is the pull request's **target** repository (`base.repo`), so
  project mapping resolves it through the existing repository links (ADR-0014). There is
  no new classification. A pull request from a fork keeps the fork as
  `source_repository`.
- A pull request's commits are listed by hash only (at most 250, then
  `commits_truncated`). Each is marked yours or not using your enabled Git identities and
  both GitHub no-reply addresses of the account. The no-reply addresses are used in memory
  only and are not added to settings.
  - Commit emails are never stored.
  - No commit items are created: commits remain the local Git collector's (ADR-0013),
    whose semantics are unchanged.
- Times are GitHub's event times: created, submitted, merged and closed. Nothing derives a
  duration.

### Privacy

- Metadata only. No diff, patch, file or content endpoint is called, and `diff_hunk` is
  never read.
- Other people are recorded by login and numeric id only. Their bodies are never kept.
- Your own bodies are kept only through `RetentionSettings::admit_body`, which is off by
  default.
- Tests check the database files and the captured logs for:
  - the token;
  - a colleague's email and your no-reply address;
  - diff-hunk text;
  - other people's text;
  - your text while bodies are off.

### Sync

- Manual only, one connection at a time, per chosen repository. There is no schedule. It
  works whether or not tracking runs, on its own database connection.
- **Cursor** (`sync_cursors`, scope `github:repo:<GitHub repository id>`):
  - `floor`: the first sync's start, now − 30 days, fixed for that repository;
  - `since`: the newest `updated_at` fully processed;
  - a fingerprint of the account id, the body setting and the enabled identities. A
    change re-reads from the floor.
- Pull requests are listed newest-updated first. Listing stops once a page reaches
  `since − 10 min`, or the floor on the first sync.
  - A sync reads at most 20 pages (2,000 pull requests) per repository, and at most
    30 pages of reviews, comments or timeline per pull request.
  - Pages follow `Link: rel="next"`, which must stay on `https://api.github.com/`.
- Items older than the floor are not stored, even on a recently updated pull request.
- **The cursor moves only after the whole repository was read.** On failure or a page
  limit, the repository is `partial` or `failed` and the next sync repeats the window.
  Storage recognises unchanged revisions (content hash), so repeats add nothing.
- **Not seen:** once all of a pull request's lists were read completely, your items under
  it that GitHub no longer lists are marked "not seen since" (`mark_not_seen`).
  - Nothing is deleted.
  - An incomplete list, an inaccessible repository or an error never marks anything.
- **Rate limits and retries:**
  - `retry-after` is honoured.
  - When the remaining quota is 0, the sync waits for `x-ratelimit-reset` + 1 s.
  - A 429 or secondary limit waits 60 s.
  - A single wait is at most 60 s, and all waits at most 180 s per sync. A longer wait
    stops the sync with the reset time in the message.
  - 5xx responses, timeouts and dropped connections are retried three times with
    exponential backoff.
  - Certificate, DNS and proxy errors are not retried and stop the sync.
- Errors that would repeat for every repository stop the run: token rejected, rate
  limit, account mismatch, certificate, DNS, proxy or storage. Other errors fail only that
  repository.
- **Bookkeeping stays apart from evidence:**
  - `sync_runs` and `sync_cursors` as before;
  - a new `source_repositories` table (migration 0006) with the chosen repositories per
    connection and each one's last status, code, actionable detail and counts.

### Connections and tokens

- **Adding a connection:**
  1. The token is checked with `GET /user` before anything is stored.
  2. The account is recorded (id and login).
  3. The token goes to Windows Credential Manager under
     `WorklogAssistant/github/github.com[-n]`.
- The app warns about classic tokens, write scopes in `x-oauth-scopes` and non-PAT
  tokens. It shows GitHub's expiry header.
- One connection per GitHub account.
- **Replace token** requires the same account id.
- **Removing a connection:**
  - deletes the credential first, then only that source's observations (ADR-0011);
  - keeps evidence another source still observes;
  - waits for a running sync to finish.
- Tokens are never returned to the frontend, logged or written to SQLite. The panel
  enters them in a password field and clears it after success.

### UI

There is one collapsible **GitHub** panel next to the Local Git panel:

- connect, replace token and remove;
- missing-token and permission states;
- chosen repositories, chosen by name, from your local github.com remotes, or from the
  token's visible repositories;
- per-repository status and error;
- **Check access**;
- **Sync now** with a summary.

The Projects and Local Git panels are unchanged.

## Consequences

- One GitHub sync of a repository costs about 1 + pages + 5 × (updated pull requests)
  requests. At 5,000 an hour, the 30-day backfill of a busy repository may need more than
  one sync. The cursor makes that safe.
- Edits to your comments are picked up only when the pull request's `updated_at` moves.
  GitHub does not guarantee that for every edit.
- A deleted pull request is not marked "not seen": its listing simply stops returning it.
- github.com only. GitHub Enterprise Server is out of scope.
- **Not implemented from ADR-0009:**
  - the per-connection explicit proxy;
  - the parsed static Windows proxy;
  - the per-connection extra CA file.
  Only environment proxies and the Windows certificate store apply. ADR-0009 records this
  as open.
