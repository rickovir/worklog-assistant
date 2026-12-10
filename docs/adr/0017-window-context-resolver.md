# ADR-0017: Window context resolver

- Status: Accepted
- Date: 2026-12-09
- Builds on: ADR-0002 (window-title privacy), ADR-0005 (tracking semantics), ADR-0008
  (evidence model), ADR-0013 (local Git collector), ADR-0014 (project mapping)

## Context

Tracked foreground-window activity says which application was in front and, when your
privacy settings keep it, the window title. Stage 8 associates that activity with the
repositories and projects that are already known (Local Git clones, GitHub and GitLab
repositories, and the project mapping of ADR-0014).

It may use only the **process name and the window title** of an activity, after the
current privacy policy is applied. It must not read browser URLs or history, IDE
active-file APIs, source files, screenshots, the clipboard or window contents. It must
never infer a project from timing, never decide between several matches, never change raw
activity or evidence, and must keep unresolved activity visible with its reason.

## Decisions

### An interpretation computed when read

- Resolution is computed from the activity rows and the current mappings every time it is
  read (`SqliteStore::resolve_window_activities`). Nothing about it is stored.
- Changing a repository link, an alias, a privacy rule, a title-capture mode, an exclusion
  or a manual assignment changes the next read, for all past activity too.
- Activity rows (a v1 table), tracking sessions, evidence and provenance are only read.
  Tests snapshot every row of `activities`, `tracking_sessions`, `evidence_items` and
  `evidence_revisions` around mapping, rule and assignment changes.
- The pure resolver (`worklog_evidence::WindowContextResolver`) has no I/O, no clock and
  no state between activities. The same inputs give the same result whatever order the
  repositories are listed in.

### Inputs, after privacy

Each stored activity first goes through `WindowActivityEvidence::from_stored`, which
re-applies the current `PrivacyPolicy` (ADR-0002). Then:

- **Excluded** (an exclude rule matches): unresolved, reason `excluded`. The resolver
  sees no process name or title.
- **Title redacted** (title capture off, or a redact rule): unresolved, reason
  `titleRedacted`. The title is never read.
- **No title:** unresolved, reason `noTitle`. **The process name alone never decides a
  project.** Process names are used only to ignore a single-word repository name that
  equals the application's own name (a repository called `postman` and the Postman app).
- The executable path is not used.

### Repository names in titles

Titles and names are compared as lowercase words: runs of letters and digits, as for
aliases (ADR-0014). A name matches only as a phrase of whole words, so `worklog-assistant`
matches `context.rs - worklog-assistant - Visual Studio Code` and
`acme/worklog-assistant · Pull Request #12`, but not `myworklog-assistants`.

The names of each known, non-excluded repository:

| Name | Strength |
|---|---|
| full remote path (`group/sub/project`) | strong |
| last two path segments (`owner/name`) | strong |
| last path segment (the repository name) | by the rule below |
| folder name of each non-excluded clone | by the rule below |

A single name is **strong** when it has two or more words (`worklog-assistant`,
`billing_engine`), or one word of at least 5 letters or digits that is not a generic word
(`api`, `app`, `web`, `backend`, `frontend`, `server`, `client`, `docs`, `test`, `main`,
`github`, `chrome`, `windows`, `studio`, `visual`, … — the list is in `context.rs`).
Otherwise it is **weak**.

- **Weak matches never decide anything.** When only weak names matched, the activity is
  unresolved with reason `weakMatchOnly`, listing them.
- A match inside a longer match that names other repositories is dropped: `worklog`
  inside `worklog-assistant`, or the bare name of a fork inside `alice/tracker-core`.
- Two or more repositories left with strong matches → **ambiguous**
  (`severalRepositories`). A fork and its original with the same name are therefore
  ambiguous unless the title qualifies the owner.
- Excluded repositories and clones are never candidates.

### Order

1. **Manual assignment** (`activity_project_overrides`): always wins, for any activity,
   including one that is excluded or has no title. Assigning is your decision, not an
   inference.
2. **Privacy** (above): excluded, redacted or untitled activity stops here, unresolved.
3. **Repository named in the title** (above).
4. **Project of that repository:** its project link (one repository belongs to at most
   one project, ADR-0014). If it has none, the folder aliases of its clones' paths, as for
   commits (ADR-0014 step 3).
5. **Title keywords** of active projects (`title_keyword` aliases, ADR-0014), as a phrase
   of whole words.
6. The projects from steps 4 and 5 together:
   - exactly one → **resolved**, with its basis (`repository`, `folderAlias` or
     `titleKeyword`; when the repository and a keyword agree, the repository basis);
   - several → **ambiguous** (`severalProjects`), including a repository of one project
     and a keyword of another, a keyword shared by two projects, or folder aliases of two
     projects on one clone;
   - none → **unresolved**, with reason `repositoryNotInProject` (a repository was named
     but belongs to no project), `weakMatchOnly` or `noMatch`.

Name aliases and project names are not used: they are for suggestions only (ADR-0014).
Archived projects keep their repository links (past activity still resolves to them), but
their title keywords no longer match, as ADR-0014 states for all new matching.

### Never from timing

Each activity is resolved on its own. An unresolved browser window between two editor
windows of a project stays unresolved. Durations are only summed for display after
resolution.

### Storage

Migration **0007** adds `activity_project_overrides` (activity → project, `created_at`),
with `ON DELETE CASCADE` on both references. It references the v1 `activities` table
without altering it (the `V1_TABLES` rule of ADR-0010 holds), and the migration goes
through the verified pre-migration backup like every other. Deleting a project removes its
manual assignments only.

### Desktop

- `get_window_context(date)` opens the database read-only and returns the local day's
  activities, each with status, project, basis, a plain-language explanation and the
  names found; and the time per status, clipped to the day.
- `set_activity_project(date, activityId, projectId | null)` sets or removes a manual
  assignment and returns the day again. Unknown activities and projects are refused.
- The "Window activity by project" panel lists the day filtered by status (unresolved
  first), shows each reason, and lets you assign an activity to an active project or
  remove your assignment. Titles are shown only when the privacy policy keeps them.
- The title-keyword hint in the Projects panel now says keywords are applied.

## Consequences

- Activity is associated with projects only on specific, explainable evidence in the
  title, so a lot of activity stays unresolved by design (chat, mail, browsers on
  unrelated pages, editors whose titles do not show the folder). The panel says why for
  each one.
- The generic-word list and the five-character rule are heuristics. A one-word repository
  with a short or common name is only found through `owner/name`, its full path, a
  multi-word clone folder, or a title keyword.
- Folder names of clones count as names: a clone checked out under a different folder name
  is found by that name too.
- IDE titles depend on the IDE's title settings. Nothing is read from the IDE itself.
- Resolution reads every known repository and alias on each request; that is fine for the
  expected size (hundreds of repositories, thousands of activities a day).
- JSON Export v1.0, tracking, daily reporting, Local Git, GitHub, GitLab and project
  resolution of evidence are unchanged. Window context is not exported.
