# ADR-0008: Evidence model

- Status: Accepted
- Date: 2026-12-08

## Context

Phase 3.5 adds development evidence next to recorded window activity: commits from local
Git repositories, pull requests and reviews from GitHub, and merge requests, approvals and
notes from GitLab Self-Managed. The evidence will later help draft worklogs, so it must be
stable, attributable to the right person, privacy-safe, and never silently rewritten.

This ADR fixes the domain model. Storage (migration 0002), collectors and connectors come
in later stages and must follow it. Git and provider safety rules are in ADR-0009.

## Decisions

### Crate

- The model lives in `crates/worklog-evidence`. It depends on `worklog-core` (for the
  window-activity privacy policy), `chrono`, `serde`, `serde_json`, `thiserror` and `sha2`
  (content hashes). It has no SQLite, Tauri, Windows, HTTP, Git or credential dependency
  and does no I/O.
- Only what Phase 3.5 needs is modelled. Ports for collectors and storage are added in the
  stage that implements them, not before.

### Evidence kinds and providers

| Kind | Provider | Stored |
|---|---|---|
| `commit` | `local_git` | yes |
| `pull_request` | `github` | yes |
| `merge_request` | `gitlab` | yes |
| `review_request` | `github` | yes |
| `review` | `github` | yes |
| `approval`, `unapproval` | `gitlab` | yes |
| `review_comment` | `github`, `gitlab` | yes |
| `window_activity` | `windows_activity` | **no**, built when read |

- **Commits are only collected from local Git.** A pull or merge request's commit list
  is part of that request's attributes (SHA plus whether you authored it), not a second
  commit item. So one commit is one item, `git:commit:<sha>`, whatever provider also
  mentions it.

### Stable identities

Evidence uids are deterministic strings built only by typed constructors, so a uid always
agrees with its kind and provider. They are opaque: nothing parses them back.

| Kind | Uid |
|---|---|
| Commit | `git:commit:<sha>` (lowercase hex, SHA-1 or SHA-256) |
| Pull request | `github:pull_request:<id>` (GitHub's global id, not the number) |
| Review | `github:review:<id>` |
| Review comment (GitHub) | `github:review_comment:<id>` |
| Conversation comment (GitHub) | `github:issue_comment:<id>`, kind `review_comment`; GitHub's issue-comment ids are a separate sequence (added in Stage 6, ADR-0015) |
| Review request | `github:review_request:<timeline event id>` |
| Merge request | `gitlab:<instance>:merge_request:<id>` (global id, not the iid) |
| Note (GitLab comment) | `gitlab:<instance>:note:<id>` |
| Approval | `gitlab:<instance>:approval:<mr id>:<user id>:<note id>`, or `…:<approved_at>` when no history is available (Stage 7: the current approval is keyed by `approved_at` whenever GitLab gives it; earlier ones by note; a note within ten minutes of a stored `approved_at` approval is that approval, ADR-0016) |
| Unapproval | `gitlab:<instance>:unapproval:<mr id>:<user id>:<note id>` |
| Window activity | `activity:<activities row id>` |

- `<instance>` is the GitLab base URL's host, lowercased, with the port only when it is
  not 443. Only `https` base URLs are accepted.
- GitHub is `github.com` only, so its uids carry no host.

### Repositories, clones and forks

Three separate entities:

- **Remote repository** (the main identity): the normalised remote URL,
  `host[:port]/path`.
  - The host is lowercased. The path is lowercased with `.git` and slashes at either end
    removed, and GitLab subgroups are kept.
  - Usernames, passwords, queries and fragments are dropped.
  - **Ports:** the scheme's default port (https 443, http 80, ssh 22, git 9418) is
    dropped. Any other port is kept, so two services on one host with different ports
    never collide.
    - The same project reached over SSH on a non-default port therefore has a different
      key from its HTTPS URL.
    - Such keys are tied together once synced, by the provider id on the same provider
      instance.
  - `ssh.github.com` (GitHub's SSH-over-443 host) is treated as `github.com`.
  - Supported forms: `https://`, `http://`, `ssh://`, `git://`, and scp-like
    `user@host:path`. Local paths and `file://` are not remotes.
  - After a sync the repository also carries:
    - the provider instance (`github.com`, or the GitLab instance key);
    - the provider's numeric id;
    - the fork parent **reported by the provider**.
- **Local clone**: identified by its working-tree path (case-insensitive, `\`
  separators), with its Git directory, root commit SHAs and **every** remote by name, for
  example `origin` → your fork and `upstream` → the original. A clone with no remotes is
  a local-only repository.
- **Root commit SHAs** are a supporting signal only. Shared roots produce a *suggestion*
  that needs your confirmation. They never merge two repositories and never imply a fork
  relationship. A fork and its original share their root commits by construction, so a
  rule based on roots would merge them.
- Two remote repositories are the same only if their keys are equal, or the **same
  provider instance** reports the same numeric id: a renamed or moved repository, or its
  SSH and HTTPS URLs. Ids from different instances (for example two GitLab instances on
  one host with different ports) are never compared.
- An evidence item points at a repository with `RepositoryRef`, either a remote
  repository or a local-only clone.
  - A pull or merge request belongs to its **target** repository. A request from a fork
    also records the fork as its source repository.
  - Commits carry no repository. Which clones and refs a commit was seen in is sync data
    (`CloneSighting`), because branches and clones change.

### Whose work it is

- **Commits:** a commit is yours when its **author** email matches, case-insensitively,
  an enabled identity.
  - Identity sources: global Git config, repository Git config, both GitHub no-reply
    formats (`ID+LOGIN@users.noreply.github.com` and `LOGIN@users.noreply.github.com`),
    the GitLab profile commit email, and identities you add by hand.
  - Each identity records its source and can be switched off. An enabled email counts in
    every repository.
  - The committer is never considered, so a cherry-pick of someone else's commit is not
    yours.
  - *Added in Stage 4 (ADR-0013):* a commit also records your author name and its
    committer: `Me { name, email }` when the committer email is an enabled identity,
    otherwise `Other` with no name or email. Both fields are optional and skipped when
    absent, so earlier commit revisions keep their hash.
  - Only your commits become evidence. A commit item's actor is always you.
- **Provider items:** the actor is `Me` when the provider's user id equals your account
  id on that instance. Otherwise it is another person, recorded by login and/or user id
  **only**. The model has no field for another person's email, and a login containing
  `@` is rejected.
- **Requested reviewers are not reviewers.**
  - A review request is its own kind, carrying a `RequestedReviewer`, and nothing
    converts it into a review.
  - A GitLab merge request's `reviewers` list is stored as `requested_reviewers` for the
    same reason.
  - A review exists only as a submitted review with a state of approved, changes
    requested, commented or dismissed. A `PENDING` state, or a review without a
    submission time, does not become evidence.
  - A GitLab approval records whether its time comes from a system note or only from the
    current approval state ("history unavailable"). An unapproval exists only from a
    system note.
- **GitLab review activity is separate from review requests.** Four things are kept
  apart:
  - **currently requested reviewers:** a merge request attribute, not activity;
  - **comments and discussion notes:** `review_comment`, with the discussion id when the
    note belongs to a thread;
  - **approvals:** `approval`;
  - **unapprovals:** `unapproval`.
  The last three are review activity (`EvidenceKind::is_review_activity`). None of them
  needs a review request to exist, so the missing GitLab review-request history never
  prevents collecting what you actually did.

### Privacy classes and content retention

- Every field of every stored kind has an explicit class, in a table per kind:
  - `identifier`: ids, states, numbers, timestamps, line counts.
  - `descriptive`: titles, subjects, branch names, file paths, logins, URLs.
  - `content`: free-text bodies (commit message bodies, descriptions, review and comment
    bodies).
- A revision's class is the highest class among the fields it actually carries.
- Window activity is `descriptive` (process name, path, title), or `identifier` once an
  exclude rule has removed its identity.
- **Bodies.** A body can only be created by the retention settings. It is admitted only
  when body storage is switched on (it is **off by default**), the author is you, and the
  text is not blank.
  - Comments and descriptions by other people are kept as metadata only.
  - A revision with a body and an actor other than you is rejected, including when read
    back from storage.
- **Never representable:** source code, diffs, `diff_hunk`, tokens, credentials in remote
  URLs (dropped when parsed), and URLs with credentials (rejected).
- Optional age-based retention (off by default) is part of the retention settings. It
  deletes; it never edits.

### Immutable revisions and mutable sync state

- **Source evidence:**
  - An `EvidenceItem` holds the uid, kind, provider and external id.
  - An `EvidenceRevision` holds what the source said: when it happened, repository, URL,
    actor and typed attributes.
  - A revision's fields are private, it has no mutating methods, and it is validated at
    construction and again on deserialisation. It is identified by a SHA-256 content hash
    of its canonical JSON (format version 1).
  - Any change produces a new revision. Going back to an earlier content reuses that
    earlier revision.
- **Operational sync metadata:** `EvidenceSyncState` (current revision, last seen time
  and run, upstream status) and `CloneSighting` live in a separate module.
  - They are never part of a revision or its hash, so a re-sync that only re-sees an item
    changes sync state and nothing else.
  - `RevisionOutcome` decides between a new item, a new revision, a return to a known
    revision, or no change.
  - Items no longer returned upstream are marked `not_seen_since`, never deleted by a
    sync.

### Window activity

- Window activity is not copied into evidence storage. `WindowActivityEvidence` is built
  when read from an `activities` row by applying the **current** `PrivacyPolicy`
  (`filter_stored`) itself, so a privacy rule added later also hides it here.
- It has a span (start and end) rather than one instant, and no content hash.

### Project associations are interpretations

- A project association names a project, an evidence uid and how it was found:
  `repository` or `manual_override`.
- It is computed when read and never written into a revision, so changing a mapping
  applies to past evidence without touching it.
- A manual override wins. Otherwise the projects linked to the item's repositories (for
  commits, the repositories of the clones it was seen in) decide:
  - exactly one project → resolved;
  - more than one → ambiguous;
  - none → unresolved.
- Nothing is guessed from timing or root commits.
- Window-title adapters (stage 8) will add a basis when they are built.
- *Amended by ADR-0014:* a repository belongs to at most one project (enforced in
  storage), and commits with no linked repository may resolve through your folder aliases
  (basis `folderAlias`), again only when exactly one project matches.

## Consequences

- Storage (stage 2) persists `EvidenceItem` and `EvidenceRevision` insert-only and keeps
  `EvidenceSyncState` and sightings in separate mutable tables, as designed in revision 2.
- A connector cannot store another person's comment body, another person's email, a
  pending review, a requested reviewer as a reviewer, or a commit you did not author. Each
  of these fails at construction.
- Changing a revision's canonical form changes its hash, so it requires a new revision
  format version.
- Known limitations:
  - Commits from a detached HEAD that are abandoned before a sync are not found
    (ADR-0009).
  - GitLab approval history depends on system-note wording, which is not a documented
    contract.
  - A GitLab review-request history is not available. Only the current reviewers are
    recorded.
