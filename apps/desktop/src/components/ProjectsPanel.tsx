// Projects (ADR-0014; UI Stage U7): projects you create, the repositories you assign to
// them, and explicit aliases. Minimal by design. Nothing is assigned automatically:
// suggestions need your click, and ambiguous matches are shown, never decided. Changing
// an assignment changes how past commits are grouped; collected evidence is never changed.
import { useCallback, useEffect, useState } from "react";
import { Archive, ArchiveRestore, FolderGit2, Pencil, Plus, Trash2, X } from "lucide-react";
import {
  api,
  errorMessage,
  type AliasKind,
  type Project,
  type ProjectConflict,
  type ProjectOverview,
  type ProjectRepository,
} from "../api";
import {
  Badge,
  Banner,
  Button,
  Card,
  CardBody,
  CardHeader,
  ConfirmDialog,
  Dialog,
  Disclosure,
  EmptyState,
  Field,
  IconButton,
  Input,
  Menu,
  NativeSelect,
  SectionLabel,
  Skeleton,
  Textarea,
  cx,
  useToast,
} from "../ui";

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

type Apply = (change: () => Promise<ProjectOverview>, success?: string) => Promise<boolean>;

function plural(n: number, one: string, many = `${one}s`): string {
  return `${n} ${n === 1 ? one : many}`;
}

function RepositoryLine({ repo }: { repo: ProjectRepository }) {
  return (
    <div className="min-w-0 flex-1">
      <p className="flex flex-wrap items-center gap-2">
        <Badge>{HOST_LABEL[repo.hostKind]}</Badge>
        <span className="font-mono text-sm break-all text-fg">{repo.label}</span>
        {repo.excluded && <Badge tone="warn">Excluded</Badge>}
      </p>
      <p className="mt-0.5 text-xs text-muted">
        {plural(repo.clones.length, "clone")} · {plural(repo.commits, "commit")}
      </p>
    </div>
  );
}

function ConflictNotice({ conflict, names }: { conflict: ProjectConflict; names: (ids: number[]) => string }) {
  if (conflict.type === "clone") {
    return (
      <li>
        Commits in <span className="font-mono text-xs break-all">{conflict.path}</span> match {names(conflict.projectIds)},
        because its remotes are assigned to different projects (often a fork and its original). They stay unassigned
        until you assign both remotes to one project or remove one assignment.
      </li>
    );
  }
  return (
    <li>
      The {ALIAS_LABEL[conflict.aliasKind].toLowerCase()} alias “{conflict.value}” belongs to {names(conflict.projectIds)},
      so it never decides between them. Remove it from all but one project.
    </li>
  );
}

// ----- one project --------------------------------------------------------------------

function AliasEditor({ project, apply }: { project: Project; apply: Apply }) {
  const [kind, setKind] = useState<AliasKind>("folder");
  const [value, setValue] = useState("");
  return (
    <section>
      <SectionLabel>Aliases</SectionLabel>
      <ul className="mt-2 flex flex-wrap gap-2">
        {project.aliases.map((alias) => (
          <li
            key={alias.id}
            className="inline-flex items-center gap-1.5 rounded-full border border-subtle bg-surface-2 py-0.5 pr-1 pl-3 text-sm"
          >
            <span className="text-muted">{ALIAS_LABEL[alias.kind]}:</span>
            <span className="text-fg">{alias.value}</span>
            <button
              type="button"
              aria-label={`Remove alias ${alias.value}`}
              className="inline-flex size-5 items-center justify-center rounded-full text-muted hover:bg-danger-soft hover:text-danger-text"
              onClick={() => void apply(() => api.removeProjectAlias(alias.id), "Alias removed")}
            >
              <X size={12} aria-hidden />
            </button>
          </li>
        ))}
        {project.aliases.length === 0 && <li className="text-sm text-muted">None.</li>}
      </ul>
      <form
        className="mt-3 grid items-end gap-2 sm:grid-cols-[12rem_minmax(0,1fr)_auto]"
        onSubmit={(e) => {
          e.preventDefault();
          if (value.trim())
            void apply(() => api.addProjectAlias(project.id, kind, value), "Alias added").then((ok) => ok && setValue(""));
        }}
      >
        <Field label="Kind">
          <NativeSelect value={kind} onChange={(e) => setKind(e.target.value as AliasKind)}>
            {(Object.keys(ALIAS_LABEL) as AliasKind[]).map((k) => (
              <option key={k} value={k}>
                {ALIAS_LABEL[k]}
              </option>
            ))}
          </NativeSelect>
        </Field>
        <Field label="Value">
          <Input
            placeholder={kind === "folder" ? "acme" : kind === "name" ? "Acme API" : "billing"}
            value={value}
            onChange={(e) => setValue(e.target.value)}
          />
        </Field>
        <Button type="submit" icon={<Plus size={16} />} disabled={!value.trim()}>
          Add alias
        </Button>
      </form>
      <p className="mt-2 text-sm text-muted">{ALIAS_HINT[kind]}</p>
    </section>
  );
}

function ProjectDetail({
  project,
  repositories,
  unassigned,
  apply,
}: {
  project: Project;
  repositories: ProjectRepository[];
  unassigned: ProjectRepository[];
  apply: Apply;
}) {
  const [editing, setEditing] = useState(false);
  const [name, setName] = useState(project.name);
  const [description, setDescription] = useState(project.description ?? "");
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [toAdd, setToAdd] = useState("");
  const archived = project.archivedAt !== null;
  const mine = repositories.filter((repo) => repo.projectId === project.id);

  return (
    <Card data-project={project.id}>
      {editing ? (
        <form
          className="space-y-3 p-5"
          onSubmit={(e) => {
            e.preventDefault();
            void apply(() => api.updateProject(project.id, name, description || null), "Project saved").then(
              (ok) => ok && setEditing(false),
            );
          }}
        >
          <Field label="Name">
            <Input value={name} onChange={(e) => setName(e.target.value)} />
          </Field>
          <Field label="Notes" hint="Optional">
            <Textarea rows={2} value={description} onChange={(e) => setDescription(e.target.value)} />
          </Field>
          <div className="flex justify-end gap-2">
            <Button
              variant="ghost"
              onClick={() => {
                setName(project.name);
                setDescription(project.description ?? "");
                setEditing(false);
              }}
            >
              Cancel
            </Button>
            <Button type="submit" variant="primary">
              Save
            </Button>
          </div>
        </form>
      ) : (
        <CardHeader
          title={
            <span className="flex flex-wrap items-center gap-2">
              {project.name}
              {archived && <Badge icon={<Archive size={11} />}>Archived</Badge>}
            </span>
          }
          description={
            <>
              {project.description && <span className="block text-fg/80">{project.description}</span>}
              {plural(project.evidenceCount, "commit")} resolved here
            </>
          }
          actions={
            <>
              <Button size="sm" variant="ghost" icon={<Pencil size={14} />} onClick={() => setEditing(true)}>
                Edit
              </Button>
              <Menu
                label={`More actions for ${project.name}`}
                items={[
                  {
                    label: archived ? "Restore" : "Archive",
                    icon: archived ? <ArchiveRestore size={14} /> : <Archive size={14} />,
                    onSelect: () =>
                      void apply(
                        () => api.setProjectArchived(project.id, !archived),
                        archived ? "Project restored" : "Project archived; its history is kept",
                      ),
                  },
                  null,
                  { label: "Delete…", icon: <Trash2 size={14} />, danger: true, onSelect: () => setConfirmDelete(true) },
                ]}
              />
            </>
          }
        />
      )}

      <CardBody className="space-y-6 border-t border-subtle pt-4">
        <section>
          <SectionLabel>Repositories</SectionLabel>
          <ul className="mt-2 divide-y divide-subtle">
            {mine.map((repo) => (
              <li key={repo.label} className="flex items-center gap-3 py-2">
                <RepositoryLine repo={repo} />
                <IconButton
                  label={`Remove ${repo.label} from ${project.name}`}
                  icon={<X size={16} />}
                  onClick={() =>
                    void apply(() => api.unassignProjectRepository(project.id, repo.key), "Repository removed")
                  }
                />
              </li>
            ))}
            {mine.length === 0 && <li className="py-2 text-sm text-muted">No repositories assigned.</li>}
          </ul>
          {!archived && unassigned.length > 0 && (
            <form
              className="mt-2 flex flex-wrap items-center gap-2"
              onSubmit={(e) => {
                e.preventDefault();
                const repo = unassigned.find((r) => r.label === toAdd);
                if (repo)
                  void apply(() => api.assignProjectRepository(project.id, repo.key), "Repository assigned").then(
                    (ok) => ok && setToAdd(""),
                  );
              }}
            >
              <NativeSelect
                className="min-w-64 flex-1 font-mono"
                aria-label="Unassigned repository to assign"
                value={toAdd}
                onChange={(e) => setToAdd(e.target.value)}
              >
                <option value="">Choose an unassigned repository…</option>
                {unassigned.map((repo) => (
                  <option key={repo.label} value={repo.label}>
                    {repo.label}
                  </option>
                ))}
              </NativeSelect>
              <Button type="submit" disabled={!toAdd}>
                Assign
              </Button>
            </form>
          )}
        </section>

        <AliasEditor project={project} apply={apply} />
      </CardBody>

      <ConfirmDialog
        open={confirmDelete}
        onOpenChange={setConfirmDelete}
        title={`Delete “${project.name}”?`}
        confirmLabel="Delete project"
        danger
        onConfirm={() => apply(() => api.deleteProject(project.id), "Project deleted")}
      >
        This removes its {plural(mine.length, "repository assignment")},{" "}
        {plural(project.aliases.length, "alias", "aliases")} and any commits you assigned to it by hand. No commits or
        other collected evidence are deleted; they just no longer belong to this project.
      </ConfirmDialog>
    </Card>
  );
}

// ----- unassigned repositories --------------------------------------------------------

function UnassignedRepository({
  repo,
  active,
  nameOf,
  apply,
}: {
  repo: ProjectRepository;
  active: Project[];
  nameOf: (id: number) => string;
  apply: Apply;
}) {
  const [target, setTarget] = useState("");
  const { suggestion } = repo;
  return (
    <li className="px-5 py-3" data-unassigned={repo.label}>
      <RepositoryLine repo={repo} />
      {repo.clones.length > 0 && (
        <p className="mt-1 font-mono text-xs break-all text-faint">{repo.clones.map((clone) => clone.path).join(" · ")}</p>
      )}
      {repo.sharesHistoryWith.length > 0 && (
        <p className="mt-1 text-sm text-warn">
          Shares history with {repo.sharesHistoryWith.join(", ")}. It may be a fork or a copy; it is a separate
          repository and is never assigned with it. Assign it to the same project only if it is the same work.
        </p>
      )}
      <div className="mt-2 flex flex-wrap items-center gap-2">
        {suggestion.type === "one" && (
          <Button
            size="sm"
            variant="primary"
            title={`Matches “${suggestion.alias}”`}
            onClick={() =>
              void apply(() => api.assignProjectRepository(suggestion.projectId, repo.key), "Repository assigned")
            }
          >
            Assign to suggested “{nameOf(suggestion.projectId)}”
          </Button>
        )}
        {suggestion.type === "ambiguous" && (
          <span className="text-sm text-warn">
            Matches several projects ({suggestion.projectIds.map(nameOf).join(", ")}); choose one.
          </span>
        )}
        <NativeSelect
          size="sm"
          className="w-48!"
          aria-label={`Project for ${repo.label}`}
          value={target}
          onChange={(e) => setTarget(e.target.value)}
        >
          <option value="">Assign to…</option>
          {active.map((project) => (
            <option key={project.id} value={project.id}>
              {project.name}
            </option>
          ))}
        </NativeSelect>
        <Button
          size="sm"
          disabled={!target}
          onClick={() => void apply(() => api.assignProjectRepository(Number(target), repo.key), "Repository assigned")}
        >
          Assign
        </Button>
      </div>
    </li>
  );
}

// ----- new project --------------------------------------------------------------------

function NewProjectDialog({
  open,
  onOpenChange,
  apply,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  apply: Apply;
}) {
  const [name, setName] = useState("");
  const [description, setDescription] = useState("");
  const [busy, setBusy] = useState(false);
  const submit = async () => {
    if (!name.trim()) return;
    setBusy(true);
    const ok = await apply(() => api.createProject(name, description || null), `Project “${name.trim()}” created`);
    setBusy(false);
    if (ok) {
      setName("");
      setDescription("");
      onOpenChange(false);
    }
  };
  return (
    <Dialog
      open={open}
      onOpenChange={onOpenChange}
      title="New project"
      description="Group repositories and window activity under one name."
      footer={
        <>
          <Button onClick={() => onOpenChange(false)}>Cancel</Button>
          <Button
            variant="primary"
            loading={busy}
            disabled={!name.trim()}
            onClick={() => void submit()}
          >
            Create project
          </Button>
        </>
      }
    >
      <form
        className="space-y-3"
        onSubmit={(e) => {
          e.preventDefault();
          void submit();
        }}
      >
        <Field label="Name">
          <Input autoFocus placeholder="Project name" value={name} onChange={(e) => setName(e.target.value)} />
        </Field>
        <Field label="Notes" hint="Optional">
          <Textarea rows={2} value={description} onChange={(e) => setDescription(e.target.value)} />
        </Field>
      </form>
    </Dialog>
  );
}

// ----- the panel ----------------------------------------------------------------------

function ProjectListItem({
  project,
  repoCount,
  selected,
  onSelect,
}: {
  project: Project;
  repoCount: number;
  selected: boolean;
  onSelect: () => void;
}) {
  return (
    <li>
      <button
        type="button"
        aria-current={selected ? "true" : undefined}
        onClick={onSelect}
        className={cx(
          "w-full rounded-lg px-3 py-2 text-left transition-colors",
          selected ? "bg-accent-soft" : "hover:bg-surface-2",
        )}
      >
        <span className={cx("block truncate font-medium", selected ? "text-accent-text" : "text-fg")}>
          {project.name}
        </span>
        <span className="block text-xs text-muted">
          {plural(repoCount, "repository", "repositories")} · {plural(project.aliases.length, "alias", "aliases")}
        </span>
      </button>
    </li>
  );
}

export function ProjectsPanel({ onError }: { onError: (message: string) => void }) {
  const toast = useToast();
  const [overview, setOverview] = useState<ProjectOverview | null>(null);
  const [selectedId, setSelectedId] = useState<number | null>(null);
  const [creating, setCreating] = useState(false);
  const [showUnassigned, setShowUnassigned] = useState(false);
  const [showConflicts, setShowConflicts] = useState(false);

  const refresh = useCallback(() => {
    api.getProjectOverview().then(setOverview).catch((e) => onError(errorMessage(e)));
  }, [onError]);

  useEffect(refresh, [refresh]);

  /** Applies a change; resolves to whether it succeeded. */
  const apply: Apply = useCallback(
    async (change, success) => {
      try {
        setOverview(await change());
        if (success) toast.success(success);
        return true;
      } catch (e) {
        toast.error("The change was not saved", errorMessage(e));
        return false;
      }
    },
    [toast],
  );

  if (!overview) {
    return (
      <div className="grid gap-4 lg:grid-cols-[16rem_minmax(0,1fr)]" aria-busy="true" aria-label="Loading">
        <Skeleton className="h-64 rounded-card" />
        <Skeleton className="h-64 rounded-card" />
      </div>
    );
  }
  const nameOf = (id: number) => overview.projects.find((p) => p.id === id)?.name ?? `#${id}`;
  const names = (ids: number[]) => ids.map((id) => `“${nameOf(id)}”`).join(" and ");
  const active = overview.projects.filter((p) => p.archivedAt === null);
  const archived = overview.projects.filter((p) => p.archivedAt !== null);
  const unassigned = overview.repositories.filter((r) => r.projectId === null && !r.excluded);
  const resolved = overview.projects.reduce((sum, p) => sum + p.evidenceCount, 0);
  const repoCount = (id: number) => overview.repositories.filter((r) => r.projectId === id).length;
  const selected =
    overview.projects.find((p) => p.id === selectedId) ?? active[0] ?? archived[0] ?? null;

  return (
    <div className="space-y-4">
      <p className="max-w-3xl text-sm text-muted">
        A project groups the repositories you assign to it. Nothing is assigned for you: suggestions need your click,
        and anything that matches several projects stays unassigned. Changing assignments regroups past commits too;
        collected evidence itself is never changed.
      </p>
      <p className="text-sm">
        <span className="font-medium">{plural(resolved, "commit")}</span> in projects ·{" "}
        {overview.ambiguousCount} matching several projects · {overview.unresolvedCount} without a project
      </p>

      {overview.conflicts.length > 0 && (
        <Banner
          tone="warn"
          title={`${plural(overview.conflicts.length, "ambiguous mapping")}`}
          action={
            <Button size="sm" onClick={() => setShowConflicts(!showConflicts)} aria-expanded={showConflicts}>
              {showConflicts ? "Hide" : "Show"}
            </Button>
          }
        >
          {showConflicts ? (
            <ul className="mt-1 list-disc space-y-1 pl-5">
              {overview.conflicts.map((conflict, i) => (
                <ConflictNotice key={i} conflict={conflict} names={names} />
              ))}
            </ul>
          ) : (
            "Some commits match several projects and stay unassigned until you settle them."
          )}
        </Banner>
      )}

      {unassigned.length > 0 && (
        <Banner
          tone="info"
          title={`${plural(unassigned.length, "unassigned repository", "unassigned repositories")}`}
          action={
            <Button size="sm" onClick={() => setShowUnassigned(!showUnassigned)} aria-expanded={showUnassigned}>
              {showUnassigned ? "Hide" : "Review"}
            </Button>
          }
        >
          Commits in these repositories belong to no project yet.
        </Banner>
      )}
      {unassigned.length > 0 && showUnassigned && (
        <Card>
          <CardHeader title="Unassigned repositories" icon={<FolderGit2 size={18} />} />
          <ul className="divide-y divide-subtle border-t border-subtle">
            {unassigned.map((repo) => (
              <UnassignedRepository key={repo.label} repo={repo} active={active} nameOf={nameOf} apply={apply} />
            ))}
          </ul>
        </Card>
      )}

      <div className="grid items-start gap-4 lg:grid-cols-[16rem_minmax(0,1fr)]">
        <Card className="p-2">
          <div className="flex items-center justify-between px-2 pt-1 pb-2">
            <SectionLabel>Projects ({active.length})</SectionLabel>
            <Button size="sm" variant="primary" icon={<Plus size={14} />} onClick={() => setCreating(true)}>
              New
            </Button>
          </div>
          {active.length === 0 ? (
            <p className="px-3 py-2 text-sm text-muted">No projects yet.</p>
          ) : (
            <ul className="space-y-0.5" aria-label="Project list">
              {active.map((p) => (
                <ProjectListItem
                  key={p.id}
                  project={p}
                  repoCount={repoCount(p.id)}
                  selected={selected?.id === p.id}
                  onSelect={() => setSelectedId(p.id)}
                />
              ))}
            </ul>
          )}
          {archived.length > 0 && (
            <Disclosure summary={`Archived (${archived.length})`} className="mt-2 border-t border-subtle px-2 pt-2">
              <ul className="space-y-0.5" aria-label="Archived projects">
                {archived.map((p) => (
                  <ProjectListItem
                    key={p.id}
                    project={p}
                    repoCount={repoCount(p.id)}
                    selected={selected?.id === p.id}
                    onSelect={() => setSelectedId(p.id)}
                  />
                ))}
              </ul>
            </Disclosure>
          )}
        </Card>

        {selected ? (
          <ProjectDetail
            key={selected.id}
            project={selected}
            repositories={overview.repositories}
            unassigned={unassigned}
            apply={apply}
          />
        ) : (
          <EmptyState
            title="No projects yet"
            action={
              <Button variant="primary" icon={<Plus size={16} />} onClick={() => setCreating(true)}>
                New project
              </Button>
            }
          >
            {overview.repositories.length === 0
              ? "Create a project, then sync your local Git repositories to assign them."
              : "Create a project to group your repositories and window activity."}
          </EmptyState>
        )}
      </div>

      <NewProjectDialog open={creating} onOpenChange={setCreating} apply={apply} />
    </div>
  );
}
