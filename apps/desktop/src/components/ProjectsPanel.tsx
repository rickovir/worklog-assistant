// Projects (ADR-0014): projects you create, the repositories you assign to them, and
// explicit aliases. Minimal by design. Nothing is assigned automatically: suggestions
// need your click, and ambiguous matches are shown, never decided. Changing an
// assignment changes how past commits are grouped; collected evidence is never changed.
import { useCallback, useEffect, useState } from "react";
import {
  api,
  errorMessage,
  type AliasKind,
  type Project,
  type ProjectConflict,
  type ProjectOverview,
  type ProjectRepository,
} from "../api";

const ALIAS_LABEL: Record<AliasKind, string> = {
  name: "Name",
  folder: "Folder",
  title_keyword: "Window-title keyword",
};

const ALIAS_HINT: Record<AliasKind, string> = {
  name: "Another name for the project. Only used to suggest it for unassigned repositories with that name.",
  folder:
    "A folder name (not a path). Commits from clones inside such a folder belong to the project when none of their repositories is assigned.",
  title_keyword:
    "Words to look for in window titles, as whole words. Window activity whose title contains them belongs to the project, unless another project also matches.",
};

const HOST_LABEL: Record<ProjectRepository["hostKind"], string> = {
  github: "GitHub",
  gitlab: "GitLab",
  remote: "Git server",
  local: "Local only",
};

function plural(n: number, one: string, many = `${one}s`): string {
  return `${n} ${n === 1 ? one : many}`;
}

function RepositoryLine({ repo }: { repo: ProjectRepository }) {
  return (
    <>
      <span className="rounded bg-slate-100 px-1.5 py-0.5 text-xs text-slate-700">{HOST_LABEL[repo.hostKind]}</span>
      <span className="break-all font-mono text-xs">{repo.label}</span>
      {repo.excluded && <span className="text-xs text-slate-500">(excluded)</span>}
      <span className="text-xs text-slate-500">
        {plural(repo.clones.length, "clone")} · {plural(repo.commits, "commit")}
      </span>
    </>
  );
}

function ConflictNotice({ conflict, names }: { conflict: ProjectConflict; names: (ids: number[]) => string }) {
  if (conflict.type === "clone") {
    return (
      <li>
        Commits in <span className="break-all font-mono text-xs">{conflict.path}</span> match{" "}
        {names(conflict.projectIds)}, because its remotes are assigned to different projects (often a fork and its
        original). They stay unassigned until you assign both remotes to one project or remove one assignment.
      </li>
    );
  }
  return (
    <li>
      The {ALIAS_LABEL[conflict.aliasKind].toLowerCase()} alias “{conflict.value}” belongs to{" "}
      {names(conflict.projectIds)}, so it never decides between them. Remove it from all but one project.
    </li>
  );
}

function AliasEditor({
  project,
  apply,
}: {
  project: Project;
  apply: (change: () => Promise<ProjectOverview>) => Promise<boolean>;
}) {
  const [kind, setKind] = useState<AliasKind>("folder");
  const [value, setValue] = useState("");
  return (
    <div className="mt-2">
      <h4 className="text-sm font-medium">Aliases</h4>
      <ul className="mt-1 flex flex-wrap gap-2">
        {project.aliases.map((alias) => (
          <li key={alias.id} className="flex items-center gap-1 rounded border border-slate-200 px-2 py-0.5 text-xs">
            <span className="text-slate-500">{ALIAS_LABEL[alias.kind]}:</span>
            <span>{alias.value}</span>
            <button
              type="button"
              aria-label={`Remove alias ${alias.value}`}
              className="ml-1 text-rose-600 hover:underline"
              onClick={() => apply(() => api.removeProjectAlias(alias.id))}
            >
              ×
            </button>
          </li>
        ))}
        {project.aliases.length === 0 && <li className="text-xs text-slate-500">None.</li>}
      </ul>
      <form
        className="mt-2 flex flex-wrap items-center gap-2"
        onSubmit={(e) => {
          e.preventDefault();
          if (value.trim()) apply(() => api.addProjectAlias(project.id, kind, value)).then((ok) => ok && setValue(""));
        }}
      >
        <select
          className="rounded border border-slate-300 px-2 py-1"
          value={kind}
          onChange={(e) => setKind(e.target.value as AliasKind)}
        >
          {(Object.keys(ALIAS_LABEL) as AliasKind[]).map((k) => (
            <option key={k} value={k}>
              {ALIAS_LABEL[k]}
            </option>
          ))}
        </select>
        <input
          className="min-w-48 flex-1 rounded border border-slate-300 px-2 py-1"
          placeholder={kind === "folder" ? "acme" : kind === "name" ? "Acme API" : "billing"}
          value={value}
          onChange={(e) => setValue(e.target.value)}
        />
        <button type="submit" className="rounded-md bg-slate-800 px-3 py-1 text-white hover:bg-slate-900">
          Add alias
        </button>
      </form>
      <p className="mt-1 text-xs text-slate-500">{ALIAS_HINT[kind]}</p>
    </div>
  );
}

function ProjectCard({
  project,
  repositories,
  unassigned,
  apply,
}: {
  project: Project;
  repositories: ProjectRepository[];
  unassigned: ProjectRepository[];
  apply: (change: () => Promise<ProjectOverview>) => Promise<boolean>;
}) {
  const [editing, setEditing] = useState(false);
  const [name, setName] = useState(project.name);
  const [description, setDescription] = useState(project.description ?? "");
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [toAdd, setToAdd] = useState("");
  const archived = project.archivedAt !== null;
  const mine = repositories.filter((repo) => repo.projectId === project.id);

  return (
    <li className="rounded-md border border-slate-200 p-3">
      {editing ? (
        <form
          className="space-y-2"
          onSubmit={(e) => {
            e.preventDefault();
            apply(() => api.updateProject(project.id, name, description || null)).then(
              (ok) => ok && setEditing(false),
            );
          }}
        >
          <input
            className="w-full rounded border border-slate-300 px-2 py-1 font-semibold"
            value={name}
            onChange={(e) => setName(e.target.value)}
          />
          <textarea
            className="w-full rounded border border-slate-300 px-2 py-1 text-sm"
            rows={2}
            placeholder="Notes (optional)"
            value={description}
            onChange={(e) => setDescription(e.target.value)}
          />
          <div className="flex gap-2">
            <button type="submit" className="rounded-md bg-slate-800 px-3 py-1 text-white hover:bg-slate-900">
              Save
            </button>
            <button
              type="button"
              className="rounded-md border border-slate-300 px-3 py-1 hover:bg-slate-100"
              onClick={() => {
                setName(project.name);
                setDescription(project.description ?? "");
                setEditing(false);
              }}
            >
              Cancel
            </button>
          </div>
        </form>
      ) : (
        <div className="flex flex-wrap items-center gap-2">
          <span className="font-semibold">{project.name}</span>
          {archived && <span className="rounded bg-slate-200 px-1.5 py-0.5 text-xs text-slate-700">Archived</span>}
          <span className="text-xs text-slate-500">{plural(project.evidenceCount, "commit")} resolved here</span>
          <span className="ml-auto flex shrink-0 gap-3">
            <button type="button" className="text-slate-600 hover:underline" onClick={() => setEditing(true)}>
              Edit
            </button>
            <button
              type="button"
              className="text-slate-600 hover:underline"
              title={archived ? "Show it again for new assignments" : "Hide it from new assignments; its history is kept"}
              onClick={() => apply(() => api.setProjectArchived(project.id, !archived))}
            >
              {archived ? "Restore" : "Archive"}
            </button>
            <button type="button" className="text-rose-600 hover:underline" onClick={() => setConfirmDelete(true)}>
              Delete
            </button>
          </span>
        </div>
      )}
      {!editing && project.description && <p className="mt-1 text-sm text-slate-600">{project.description}</p>}

      {confirmDelete && (
        <div role="alertdialog" className="mt-2 rounded border border-rose-200 bg-rose-50 p-2 text-sm">
          <p>
            Delete “{project.name}”? This removes its {plural(mine.length, "repository assignment")},{" "}
            {plural(project.aliases.length, "alias", "aliases")} and any commits you assigned to it by hand. No
            commits or other collected evidence are deleted; they just no longer belong to this project.
          </p>
          <div className="mt-2 flex gap-2">
            <button
              type="button"
              className="rounded-md bg-rose-700 px-3 py-1 text-white hover:bg-rose-800"
              onClick={() => apply(() => api.deleteProject(project.id)).then(() => setConfirmDelete(false))}
            >
              Delete project
            </button>
            <button
              type="button"
              className="rounded-md border border-slate-300 px-3 py-1 hover:bg-slate-100"
              onClick={() => setConfirmDelete(false)}
            >
              Cancel
            </button>
          </div>
        </div>
      )}

      <h4 className="mt-2 text-sm font-medium">Repositories</h4>
      <ul className="mt-1 space-y-1">
        {mine.map((repo) => (
          <li key={repo.label} className="flex flex-wrap items-center gap-2">
            <RepositoryLine repo={repo} />
            <button
              type="button"
              className="ml-auto shrink-0 text-rose-600 hover:underline"
              onClick={() => apply(() => api.unassignProjectRepository(project.id, repo.key))}
            >
              Remove
            </button>
          </li>
        ))}
        {mine.length === 0 && <li className="text-xs text-slate-500">No repositories assigned.</li>}
      </ul>
      {!archived && unassigned.length > 0 && (
        <form
          className="mt-2 flex flex-wrap items-center gap-2"
          onSubmit={(e) => {
            e.preventDefault();
            const repo = unassigned.find((r) => r.label === toAdd);
            if (repo) apply(() => api.assignProjectRepository(project.id, repo.key)).then((ok) => ok && setToAdd(""));
          }}
        >
          <select
            className="min-w-64 flex-1 rounded border border-slate-300 px-2 py-1 font-mono text-xs"
            value={toAdd}
            onChange={(e) => setToAdd(e.target.value)}
          >
            <option value="">Choose an unassigned repository…</option>
            {unassigned.map((repo) => (
              <option key={repo.label} value={repo.label}>
                {repo.label}
              </option>
            ))}
          </select>
          <button
            type="submit"
            disabled={!toAdd}
            className="rounded-md bg-slate-800 px-3 py-1 text-white hover:bg-slate-900 disabled:opacity-50"
          >
            Assign
          </button>
        </form>
      )}

      <AliasEditor project={project} apply={apply} />
    </li>
  );
}

function UnassignedRepository({
  repo,
  active,
  nameOf,
  apply,
}: {
  repo: ProjectRepository;
  active: Project[];
  nameOf: (id: number) => string;
  apply: (change: () => Promise<ProjectOverview>) => Promise<boolean>;
}) {
  const [target, setTarget] = useState("");
  const { suggestion } = repo;
  return (
    <li className="py-2">
      <div className="flex flex-wrap items-center gap-2">
        <RepositoryLine repo={repo} />
      </div>
      {repo.clones.length > 0 && (
        <div className="mt-0.5 break-all font-mono text-xs text-slate-500">
          {repo.clones.map((clone) => clone.path).join(" · ")}
        </div>
      )}
      {repo.sharesHistoryWith.length > 0 && (
        <p className="mt-1 text-xs text-amber-700">
          Shares history with {repo.sharesHistoryWith.join(", ")}. It may be a fork or a copy; it is a separate
          repository and is never assigned with it. Assign it to the same project only if it is the same work.
        </p>
      )}
      <div className="mt-1 flex flex-wrap items-center gap-2">
        {suggestion.type === "one" && (
          <button
            type="button"
            className="rounded-md border border-sky-300 bg-sky-50 px-2 py-0.5 text-xs text-sky-800 hover:bg-sky-100"
            title={`Matches “${suggestion.alias}”`}
            onClick={() => apply(() => api.assignProjectRepository(suggestion.projectId, repo.key))}
          >
            Assign to suggested “{nameOf(suggestion.projectId)}”
          </button>
        )}
        {suggestion.type === "ambiguous" && (
          <span className="text-xs text-amber-700">
            Matches several projects ({suggestion.projectIds.map(nameOf).join(", ")}); choose one.
          </span>
        )}
        <select
          className="rounded border border-slate-300 px-2 py-0.5 text-xs"
          value={target}
          onChange={(e) => setTarget(e.target.value)}
        >
          <option value="">Assign to…</option>
          {active.map((project) => (
            <option key={project.id} value={project.id}>
              {project.name}
            </option>
          ))}
        </select>
        <button
          type="button"
          disabled={!target}
          className="rounded-md bg-slate-800 px-2 py-0.5 text-xs text-white hover:bg-slate-900 disabled:opacity-50"
          onClick={() => apply(() => api.assignProjectRepository(Number(target), repo.key))}
        >
          Assign
        </button>
      </div>
    </li>
  );
}

export function ProjectsPanel({ onError }: { onError: (message: string) => void }) {
  const [overview, setOverview] = useState<ProjectOverview | null>(null);
  const [name, setName] = useState("");
  const [description, setDescription] = useState("");

  const refresh = useCallback(() => {
    api.getProjectOverview().then(setOverview).catch((e) => onError(errorMessage(e)));
  }, [onError]);

  useEffect(refresh, [refresh]);

  /** Applies a change; resolves to whether it succeeded. */
  const apply = useCallback(
    async (change: () => Promise<ProjectOverview>) => {
      try {
        setOverview(await change());
        return true;
      } catch (e) {
        onError(errorMessage(e));
        return false;
      }
    },
    [onError],
  );

  if (!overview) return null;
  const nameOf = (id: number) => overview.projects.find((p) => p.id === id)?.name ?? `#${id}`;
  const names = (ids: number[]) => ids.map((id) => `“${nameOf(id)}”`).join(" and ");
  const active = overview.projects.filter((p) => p.archivedAt === null);
  const archived = overview.projects.filter((p) => p.archivedAt !== null);
  const unassigned = overview.repositories.filter((r) => r.projectId === null && !r.excluded);
  const resolved = overview.projects.reduce((sum, p) => sum + p.evidenceCount, 0);

  return (
    <details
      className="mt-6 rounded-md border border-slate-200 bg-white p-4"
      onToggle={(e) => (e.currentTarget as HTMLDetailsElement).open && refresh()}
    >
      <summary className="cursor-pointer font-semibold">Projects</summary>
      <p className="mt-1 text-xs text-slate-500">
        A project groups the repositories you assign to it. Nothing is assigned for you: suggestions need your
        click, and anything that matches several projects stays unassigned. Changing assignments regroups past
        commits too; collected evidence itself is never changed.
      </p>
      <p className="mt-2 text-sm">
        {plural(resolved, "commit")} in projects · {overview.ambiguousCount} matching several projects ·{" "}
        {overview.unresolvedCount} without a project
      </p>

      {overview.conflicts.length > 0 && (
        <div className="mt-2 rounded border border-amber-200 bg-amber-50 p-2 text-sm">
          <p className="font-medium">Ambiguous mappings</p>
          <ul className="mt-1 list-disc space-y-1 pl-5">
            {overview.conflicts.map((conflict, i) => (
              <ConflictNotice key={i} conflict={conflict} names={names} />
            ))}
          </ul>
        </div>
      )}

      <form
        className="mt-3 flex flex-wrap items-center gap-2"
        onSubmit={(e) => {
          e.preventDefault();
          if (!name.trim()) return;
          apply(() => api.createProject(name, description || null)).then((ok) => {
            if (ok) {
              setName("");
              setDescription("");
            }
          });
        }}
      >
        <input
          className="w-56 rounded border border-slate-300 px-2 py-1"
          placeholder="Project name"
          value={name}
          onChange={(e) => setName(e.target.value)}
        />
        <input
          className="min-w-48 flex-1 rounded border border-slate-300 px-2 py-1"
          placeholder="Notes (optional)"
          value={description}
          onChange={(e) => setDescription(e.target.value)}
        />
        <button type="submit" className="rounded-md bg-slate-800 px-3 py-1 text-white hover:bg-slate-900">
          Create project
        </button>
      </form>

      <ul className="mt-3 space-y-3">
        {active.map((project) => (
          <ProjectCard
            key={project.id}
            project={project}
            repositories={overview.repositories}
            unassigned={unassigned}
            apply={apply}
          />
        ))}
        {active.length === 0 && <li className="text-slate-500">No projects yet.</li>}
      </ul>

      <h3 className="mt-4 font-semibold">Unassigned repositories</h3>
      <ul className="mt-1 divide-y divide-slate-100">
        {unassigned.map((repo) => (
          <UnassignedRepository
            key={repo.label}
            repo={repo}
            active={active}
            nameOf={nameOf}
            apply={apply}
          />
        ))}
        {unassigned.length === 0 && (
          <li className="py-2 text-slate-500">
            {overview.repositories.length === 0
              ? "No repositories yet. Sync your local Git repositories first."
              : "Every repository is assigned."}
          </li>
        )}
      </ul>

      {archived.length > 0 && (
        <details className="mt-4">
          <summary className="cursor-pointer font-semibold">Archived projects ({archived.length})</summary>
          <ul className="mt-2 space-y-3">
            {archived.map((project) => (
              <ProjectCard
                key={project.id}
                project={project}
                repositories={overview.repositories}
                unassigned={unassigned}
                apply={apply}
              />
            ))}
          </ul>
        </details>
      )}
    </details>
  );
}
