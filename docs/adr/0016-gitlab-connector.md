# ADR-0016: GitLab Self-Managed connector

- Status: Accepted
- Date: 2026-12-09
- Builds on: ADR-0008 (evidence model), ADR-0009 (provider safety), ADR-0010 (storage),
  ADR-0011 (provenance), ADR-0012 (credentials), ADR-0014 (project mapping),
  ADR-0015 (GitHub connector, whose structure this follows)

## Context

Stage 7 collects merge-request work from GitLab Self-Managed instances you name (Stage 0
probed 19.5.8-ee): merge requests and who wrote them, your comments, your approvals and
unapprovals, and reviewer requests. It must keep apart being a requested reviewer,
commenting, approving and authoring. Being a requested reviewer is never review work.
Timestamps are events, never durations.

## Decisions

### Crates

- **`worklog-http`** is reused unchanged in behaviour: `ureq` `=3.6.0`, the Windows
  certificate store, HTTPS only, the token as `Authorization: Bearer` (GitLab documents
  it for personal access tokens next to `PRIVATE-TOKEN`), and the token resent only to
  the same host on redirects. `Waiter`, `SystemWaiter` and `WaitPolicy` moved here from
  `worklog-github` (which re-exports them) so both connectors share them.
- **`worklog-gitlab`** mirrors `worklog-github`: `api` (GET only, rate limits, retries,
  pagination), `wire` (only the JSON fields read), `convert` (JSON → revisions),
  `sync`, `connect` (token check, projects, access check), `error`.
- **No `glab`**, no other tool's configuration or credentials, no GraphQL.

### Instances and addresses

- The base URL is per connection: `https://host`, `https://host:port` or
  `https://host/path` (relative URL root). It must be `https`; nothing defaults to
  gitlab.com. The API root is `<base URL>/api/v4`.
- The instance key in uids is `host` or `host:port` (443 dropped), so the same host on
  two ports is two instances, and `https://H/` and `https://H:443` are one.
- Every request must stay under the API root. Pagination uses `X-Next-Page`, applied to
  the first URL by the app; a `Link: rel="next"` is followed only under the API root.
  A server with a misconfigured external URL therefore cannot redirect requests.
- A project's key is its web address (`host[:port]/prefix/group/project`). The API uses
  the path after the instance's own path, URL-encoded as one segment. A project or fork
  whose web address is on another instance is refused, never followed.

### Endpoints and the token scope

All `GET`, all checked against the GitLab REST documentation (v4) for Stage 7:

| Endpoint | Used for |
|---|---|
| `/user` | the account (id, username); emails are never read |
| `/personal_access_tokens/self` | scopes and expiry (15.5+); optional |
| `/metadata`, else `/version` | the version; optional |
| `/projects?membership=true&simple=true` | projects to choose from |
| `/projects/:id` (path or id) | project id, web address, fork parent; fork source projects |
| `/projects/:id/merge_requests?state=all&order_by=updated_at&sort=desc&updated_after=…` | merge requests, authors, requested reviewers |
| `/projects/:id/merge_requests/:iid/discussions` | comments (threads and single), system notes |
| `/projects/:id/merge_requests/:iid/approvals` | current approvals, `approved_at` |
| `/projects/:id/merge_requests/:iid/commits` | which commits are yours (email compared in memory) |

- **Scope: `read_api`** with at least the Reporter role. Adding a connection reads
  `/personal_access_tokens/self`: a token whose listed scopes have neither `read_api`
  nor `api` is refused (every sync would fail), and `api` or any write scope gives a
  warning. Instances without that endpoint are told to check the scope themselves.
- **Not requested:** diffs, changes, raw files, blobs, versions, suggestions' content,
  `/reviewers` (its `created_at` is the assignment time, not when a review was
  submitted), `approved_by_ids[]` filters (not needed: approvals are read per merge
  request).
- **Check access** calls each endpoint once for a chosen project and shows which
  answered. Running it with your own token is the live confirmation; this stage never
  sent a real token to any instance.

### Errors

- 401 → token rejected; 403 with `insufficient_scope` (body `error` or
  `WWW-Authenticate`) → names `read_api`; other 403 → role may not allow it (Reporter);
  404 → not found or not visible; `/user` answering 404 or non-JSON → no GitLab API at
  this address; 429 → waited out (`Retry-After`, else `RateLimit-Reset`) within the
  budget (60 s once, 180 s per sync), else rate limited; 5xx and dropped connections →
  three retries with backoff; certificate, DNS and proxy errors are not retried.
- Token rejected, missing scope, rate limited, wrong account, network and storage
  errors stop the whole sync; anything else fails only its project.

### What is collected

| Item (uid) | Kind | When |
|---|---|---|
| `gitlab:<instance>:merge_request:<global id>` | ChangeRequest | you wrote it, you are a requested reviewer, any item below exists, or this connection already observes it |
| `gitlab:<instance>:note:<note id>` | ReviewComment | your non-system notes only |
| `gitlab:<instance>:approval:<mr>:<user>:<approved_at>` | Approval (`CurrentState`) | your current approval, timed by `approved_at` |
| `gitlab:<instance>:approval:<mr>:<user>:<note id>` | Approval (`SystemNote`) | your earlier approvals, and all approvals on versions without `approved_at`, from confirmed system notes |
| `gitlab:<instance>:unapproval:<mr>:<user>:<note id>` | Approval (unapproval) | your unapprovals, from confirmed system notes only |

- **No new identity types.** All uids already existed in ADR-0008.
- **Requested reviewers** are recorded on the merge request
  (`requested_reviewers`, "requested only; not reviews"), so a reviewer request never
  becomes a review, and no review item exists for GitLab.
- **Comments:** thread id (`discussion`, absent for a single comment), `in_reply_to` =
  the thread's first note, file and line from the diff position (no code, no SHAs).
- **Approvals across versions.** System-note wording is not an API contract, so it is
  used only after it is confirmed on the instance: an approver in the approval state
  has an "approved this merge request" note (within ten minutes of `approved_at` when
  given). The confirmation is bookkeeping in `sync_cursors` (scope `gitlab:instance`)
  and part of the cursor fingerprint, so confirming re-reads from the 30-day floor.
  Until confirmed, no unapproval is recorded and an approval without `approved_at` has
  no time and is left out (counted as "approvals without time"). An approval note
  within ten minutes of an approval recorded from `approved_at`, now or earlier, is that
  approval, so it is never stored twice. 404/403 on approvals (editions or roles without
  them) records none and says so.
- **Version differences:** `draft` falls back to `work_in_progress`; missing
  `reviewers`, `source_project_id`, `updated_at` on notes, `approved_at`, `/metadata`
  and `/personal_access_tokens/self` are all tolerated as unavailable.
- **Commits:** up to 300 per merge request; authorship from your Git identities. No
  commit items (Local Git owns those).
- Every item points at the merge request's **target** project. Project mapping resolves
  through it with the existing rules (ADR-0014).

### Privacy

- Metadata only. Bodies (descriptions, comments) are kept only for your own items and
  only with body storage on (`RetentionSettings::admit_body`); off by default. Other
  people: username and id only. Emails (`public_email`, commit emails) and suggestion
  content are never deserialized or never stored. System-note text is compared, never
  stored. Tested against the database bytes and logs.

### Sync

- Manual only, one GitLab sync at a time, independent of tracking.
- **Cursor** per project (`sync_cursors`, scope `gitlab:project:<GitLab project id>`):
  the 30-day floor (fixed), the newest fully processed `updated_at`, and a fingerprint
  of account, body setting, identities and approval capabilities. A changed
  fingerprint re-reads from the floor. Each sync lists from `since − 10 min`.
- The cursor moves only after the whole project was read. Page limits (20 MR pages,
  30 discussion pages per MR) leave the project `partial`. Restarting after any failure
  re-reads; storage recognises what it has, so no duplicates.
- **Not seen:** after a complete discussion listing, your comments GitLab no longer
  lists are marked "not seen since", never deleted. Approvals are never marked. A merge
  request that is deleted or hidden between listing and reading is skipped; nothing is
  removed.
- Status per project is stored in `source_repositories` (as for GitHub;
  `pull_requests_seen` holds merge requests seen).

### Connections and tokens

- Add: address + token → `/user`, scopes, version; stored only when accepted. One
  connection per account and instance; any number of instances.
- Credential Manager name `WorklogAssistant/gitlab/<host[:port]>` (with a suffix when
  taken). Replace token requires the same account id. Removing a connection deletes its
  token and only evidence no other source observes (ADR-0011).

### UI

A **GitLab Self-Managed** panel next to GitHub: instance address and token, connection
cards (missing-token state, Replace token, Remove connection, Sync now with a summary),
projects (add by path with suggestions from local clones on that instance, "Choose from
GitLab…", Check access, Remove), per-project status and errors. The GitHub, Local Git and
Projects panels are unchanged.

## Consequences

- No migration: `source_repositories` and the evidence schema already supported GitLab.
- Approval history appears only on instances whose wording is confirmed. Instances in
  another language record current approvals only.
- An instance upgraded to a version with `approved_at` keys new current approvals by
  time; earlier note-keyed approvals stay, and the ten-minute rule prevents doubles for
  approvals already stored from `approved_at`.
- **Limitations:** submitted review states (`/reviewers`) have no submission time and
  are not recorded; reviewer *requests* have no time of their own on GitLab (only the
  merge request's); per-connection proxy and CA file remain open from ADR-0009; the live
  check against 19.5.8-ee with a `read_api` token is left to the user (Check access).
