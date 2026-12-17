# ADR-0014: Project mapping

- Status: Accepted
- Date: 2026-12-09
- Builds on: ADR-0008 (project associations are interpretations), ADR-0010 (kinds of
  data), ADR-0011 (provenance), ADR-0013 (local Git collector)

## Context

Several local repositories often make up one piece of work. Stage 5 lets you group them
into projects. A project must be something you create and manage. It must never be
inferred from folder names, root commits or other repository metadata alone, and mapping
must never change, duplicate or re-hash collected evidence.

Stage 2 already created `projects`, `project_repositories` and
`evidence_project_overrides`, with read-time resolution (ADR-0008). This stage completes
them.

## Decisions

### Projects

- **Fields:** a name (required, at most 100 characters), an optional description (at most
  2000), and created, updated and archived times.
- **Names:** unique ignoring case. Storage compares lowercase names in Rust because
  SQLite's `NOCASE` folds ASCII only, so `Café` and `CAFÉ` collide.
- **Archiving:**
  - hides a project from new assignments, suggestions and title-keyword matching;
  - keeps its repository links, aliases and manual assignments, so past evidence still
    resolves to it;
  - can be undone by restoring the project.
- **Deleting:**
  - removes the project with its links, aliases and manual assignments (foreign-key
    cascades) and reports what was removed;
  - leaves evidence, revisions, observations and sightings untouched; those items simply
    resolve without the project.

### Repository mapping

- **What can be assigned:**
  - a remote repository, identified by `RemoteRepositoryKey` (host, non-default port,
    path), whether hosted on GitHub, GitLab or any other server;
  - a clone without remotes (local-only).
  - A clone that has remotes is assigned through its remote repositories; assigning the
    clone itself is refused with that explanation.
- **Several clones:** a remote repository covers every clone of it, so several local
  clones of one remote need one assignment, and a commit seen in all of them counts once.
- **One project per repository:**
  - enforced by partial unique indexes and by `link_project_repository`, which refuses
    with the other project's name;
  - moving a repository means removing it first, so it never changes project by
    accident;
  - assigning it again to its own project does nothing;
  - a repository not yet seen can be assigned before its first sync.
- **Forks:**
  - a fork has a different remote key, so it is a different repository with its own
    mapping;
  - shared root commits only show "shares history with …" in the UI; they never link,
    suggest or merge anything;
  - a repository sharing history with an *assigned* repository gets **no** suggestion at
    all. A fork usually has its original's name, and a one-click name suggestion would
    invite exactly the merge this rule forbids.
- **Unassigned repositories:** every remote repository and local-only clone without a
  project is listed with its clones, your commit count, history-sharing hints and a
  suggestion.

### Aliases

Aliases are explicit (`project_aliases`). The same alias may belong to two projects;
matching then reports both and decides nothing.

| Kind | Normalised key | Matches | Used for |
|---|---|---|---|
| `name` | lowercase words (runs of letters and digits): `Acme API` = `acme-api` = `ACME_API` | a whole name, word for word | **suggestions only**, for unassigned repositories (repository name, clone folder name). The project's own name counts as a name alias here. |
| `folder` | one folder name, lowercase; paths (`\`, `/`, `:`) rejected | any folder of a clone's path, exactly (`acme` matches `C:\work\acme\api`, not `acme-tools`) | resolving commits whose repositories are not assigned (below), and suggestions |
| `title_keyword` | lowercase words, at least 3 letters or digits | the words as a phrase of whole words in a title | window activity of active projects (window context resolution, ADR-0017); never evidence |

### Resolution

Computed when read for one item (`resolve_project`) or all of them
(`resolve_all_projects`, `project_evidence_counts`):

1. **Manual assignment** (`evidence_project_overrides`): always wins, even for an
   archived project.
2. **Repository mapping:**
   - for a commit, the repositories of the non-excluded clones it was seen in, plus
     repositories a provider saw it in;
   - for a pull or merge request, its target repository.
   - Exactly one project → resolved. Two or more → **ambiguous**, and resolution stops.
3. **Folder alias:**
   - only for commits, and only when step 2 found no project;
   - checked against the folder paths of the clones the commit was seen in;
   - exactly one project → resolved (basis `folderAlias`); two or more → ambiguous.
4. Otherwise **unresolved**.

Rules that hold throughout:
- Nothing is chosen for you. Name aliases, project names, title keywords, root commits
  and timing never resolve evidence. (Title keywords resolve window activity only, ADR-0017.)
- Nothing is written to evidence: changing a link, alias or override changes the next
  read, including for all past evidence.
- Revisions, hashes and provenance are unchanged; this is tested by snapshotting every
  evidence and provenance table around mapping changes.

**Conflicts** (`project_mapping_conflicts`) list what makes evidence ambiguous:
- a non-excluded clone whose remotes belong to different projects (typically a fork and
  its original);
- an alias shared by several projects.

The UI shows each conflict with what to do about it.

### Migration 0005

Interpretation tables only:
- `ALTER TABLE projects ADD COLUMN` adds `description`, `archived_at` and `updated_at`
  (set to `created_at`).
- Partial unique indexes make one project per repository. If a repository was linked to
  several projects through the Stage 2 API, the **oldest link is kept**; no UI could
  create such links, so none is expected.
- Adds the `project_aliases` table.

Evidence tables, the v1 tables and the exporter are not touched. It runs in the same
verified-backup, single-transaction upgrade as every migration (ADR-0010).

### Desktop

- **Projects section** (collapsible, below Local Git repositories):
  - commit counts: in projects, matching several projects, without a project;
  - an "Ambiguous mappings" box explaining each conflict;
  - creating projects;
  - each project's card with edit (name, notes), archive or restore, and delete (inline
    confirmation stating that no evidence is deleted);
  - assigned repositories with Remove, and Assign from the unassigned list;
  - aliases (add with kind, remove);
  - unassigned repositories with clones, history-sharing warnings, an "Assign to
    suggested …" button (only for a single, unambiguous suggestion), and an explicit
    "Assign to…" choice;
  - archived projects in their own collapsed list.
- Repositories cross the IPC boundary as `{type, host, port, path}` or
  `{type: "localOnly", cloneId}` and are re-validated through `RemoteRepositoryKey` /
  `LocalCloneId` before use.
- Storage refusals arrive as readable `invalid_input` messages.

## Consequences

- One project can span GitHub, GitLab, other servers and local-only repositories. A
  repository never resolves to two projects through its own mapping.
- Ambiguity remains possible, but is always visible and never decided:
  - a clone with remotes in different projects;
  - a commit seen in clones of different projects;
  - shared or overlapping folder aliases.
- **Limitations:**
  - A local-only clone's assignment is keyed by its row. Forgetting the clone removes the
    assignment, and it is not restored if the clone is found again.
  - A local-only clone that later gains a remote resolves through the remote, which
    starts unassigned.
  - Commit counts per repository cover your commits seen in local clones.
- **Real-data check** (scratchpad copy of the v4 database from Stage 4, ~6,846 commits):
  - migrated to v5 with a verified backup;
  - 82 assignable repositories listed in 6 ms;
  - resolving every commit took about 67 ms;
  - assigning three repositories resolved exactly the SQL union of their commits (5,375,
    commits shared between two repositories counted once);
  - deleting the project removed 3 links and 1 alias and nothing else.
