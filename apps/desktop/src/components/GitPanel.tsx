// Local Git collector settings (ADR-0013; UI Stage U8): scan roots, repositories added by
// hand, your Git identities, repository status and Sync now. Sync now works whether or not
// tracking runs. Reads commits you authored with read-only Git commands only.
import { useEffect, useState } from "react";
import { EyeOff, FolderOpen, FolderSearch, Plus, RefreshCw, Trash2, X } from "lucide-react";
import { api, errorMessage, type GitOverview, type GitRepository, type GitSyncSummary } from "../api";
import { formatTime } from "../lib/format";
import {
  Badge,
  Button,
  Card,
  CardBody,
  CardHeader,
  EmptyState,
  Field,
  IconButton,
  Input,
  Menu,
  Skeleton,
  Switch,
  useToast,
  type Tone,
} from "../ui";
import { SyncResult, useApply } from "./sources/SourceParts";

const STATE: Record<GitRepository["state"], { label: string; tone: Tone }> = {
  ok: { label: "Synced", tone: "success" },
  unreadable: { label: "Unreadable", tone: "danger" },
  failed: { label: "Failed", tone: "danger" },
  excluded: { label: "Excluded", tone: "neutral" },
  missing: { label: "Not found", tone: "warn" },
};

function syncMessage(summary: GitSyncSummary): string {
  const parts = [
    `${summary.repositories} ${summary.repositories === 1 ? "repository" : "repositories"}`,
    `${summary.revisionsAdded} new ${summary.revisionsAdded === 1 ? "commit" : "commits"} stored`,
  ];
  if (summary.failed > 0) parts.push(`${summary.failed} could not be read (see below)`);
  if (summary.scanTruncated) parts.push("the scan stopped at its folder limit; add narrower scan roots");
  if (summary.missingRoots.length > 0) parts.push(`missing scan roots: ${summary.missingRoots.join(", ")}`);
  return `Sync ${summary.status === "ok" ? "finished" : "finished with problems"}: ${parts.join("; ")}.`;
}

function PathList({ paths, empty, onRemove }: { paths: string[]; empty: string; onRemove: (path: string) => void }) {
  return (
    <ul className="divide-y divide-subtle rounded-lg border border-subtle">
      {paths.map((path) => (
        <li key={path} className="flex items-center gap-2 px-3 py-1.5">
          <FolderOpen size={14} className="shrink-0 text-muted" aria-hidden />
          <span className="min-w-0 flex-1 font-mono text-sm break-all">{path}</span>
          <IconButton label={`Remove ${path}`} icon={<X size={14} />} onClick={() => onRemove(path)} />
        </li>
      ))}
      {paths.length === 0 && <li className="px-3 py-2 text-sm text-muted">{empty}</li>}
    </ul>
  );
}

function FolderInput({ label, onAdd }: { label: string; onAdd: (path: string) => Promise<boolean> }) {
  const [path, setPath] = useState("");
  return (
    <form
      className="mt-2 flex flex-wrap items-center gap-2"
      onSubmit={(e) => {
        e.preventDefault();
        if (path.trim()) void onAdd(path).then((ok) => ok && setPath(""));
      }}
    >
      <Input
        mono
        className="min-w-64 flex-1"
        aria-label={label}
        placeholder="C:\Users\me\source"
        value={path}
        onChange={(e) => setPath(e.target.value)}
      />
      <Button
        icon={<FolderSearch size={16} />}
        onClick={() =>
          void api.chooseGitFolder().then((chosen) => {
            if (chosen) setPath(chosen);
          })
        }
      >
        Browse…
      </Button>
      <Button type="submit" variant="primary" icon={<Plus size={16} />} disabled={!path.trim()}>
        {label}
      </Button>
    </form>
  );
}

function RepositoryRow({ repo, apply }: { repo: GitRepository; apply: ReturnType<typeof useApply<GitOverview>> }) {
  return (
    <li className="px-5 py-3" data-repository={repo.path}>
      <div className="flex items-start gap-3">
        <div className="min-w-0 flex-1">
          <p className="flex flex-wrap items-center gap-2">
            <Badge tone={STATE[repo.state].tone}>{STATE[repo.state].label}</Badge>
            <span className="font-mono text-sm break-all text-fg">{repo.path}</span>
            {repo.manual && <Badge>Added by hand</Badge>}
          </p>
          <p className="mt-1 text-xs text-muted">
            {repo.head && <>HEAD: {repo.head} · </>}
            {repo.worktreeCount > 1 && <>{repo.worktreeCount} worktrees · </>}
            last sync {formatTime(repo.lastSyncAt)}
            {repo.state === "ok" && <> · {repo.commitsAdded} new commits</>}
          </p>
          {repo.errorDetail && <p className="mt-1 text-sm text-danger-text">{repo.errorDetail}</p>}
        </div>
        <Menu
          label={`More actions for ${repo.path}`}
          items={[
            ...(repo.cloneId && repo.state !== "excluded"
              ? [
                  {
                    label: (
                      <span>
                        Exclude
                        <span className="block text-xs font-normal text-muted">Delete its commits; never collect it again</span>
                      </span>
                    ),
                    icon: <EyeOff size={14} />,
                    danger: true,
                    onSelect: () => void apply(() => api.excludeGitRepository(repo.cloneId!), "Repository excluded"),
                  },
                ]
              : []),
            {
              label: (
                <span>
                  Forget
                  <span className="block text-xs font-normal text-muted">
                    Delete its commits and status; collected again if found
                  </span>
                </span>
              ),
              icon: <Trash2 size={14} />,
              onSelect: () => void apply(() => api.forgetGitRepository(repo.path, repo.cloneId), "Repository forgotten"),
            },
          ]}
        />
      </div>
    </li>
  );
}

export function GitPanel({ onError }: { onError: (message: string) => void }) {
  const toast = useToast();
  const [overview, setOverview] = useState<GitOverview | null>(null);
  const [syncing, setSyncing] = useState(false);
  const [result, setResult] = useState<{ ok: boolean; text: string } | null>(null);
  const [email, setEmail] = useState("");
  const [githubId, setGithubId] = useState("");
  const [githubLogin, setGithubLogin] = useState("");
  const [idError, setIdError] = useState<string | null>(null);
  const apply = useApply<GitOverview>(setOverview);

  useEffect(() => {
    api.getGitOverview().then(setOverview).catch((e) => onError(errorMessage(e)));
  }, [onError]);

  const syncNow = async () => {
    setSyncing(true);
    setResult(null);
    try {
      const summary = await api.syncGitNow();
      setOverview(summary.overview);
      setResult({ ok: summary.status === "ok", text: syncMessage(summary) });
    } catch (e) {
      toast.error("Sync failed", errorMessage(e));
    } finally {
      setSyncing(false);
    }
  };

  if (!overview) {
    return (
      <div className="space-y-4" aria-busy="true" aria-label="Loading">
        <Skeleton className="h-28 rounded-card" />
        <Skeleton className="h-40 rounded-card" />
      </div>
    );
  }
  const { git } = overview;
  const synced = overview.repositories.filter((r) => r.state === "ok").length;
  const lastSync = overview.repositories.reduce<string | null>(
    (m, r) => (m === null || Date.parse(r.lastSyncAt) > Date.parse(m) ? r.lastSyncAt : m),
    null,
  );

  return (
    <div className="space-y-4">
      <Card>
        <CardHeader
          title="Local Git repositories"
          description={
            git.path ? (
              <>
                {overview.repositories.length} repositories · {synced} synced
                {lastSync && <> · last sync {formatTime(lastSync)}</>} · Git {git.version}{" "}
                <span className="font-mono text-xs">({git.path})</span>
              </>
            ) : (
              <span className="text-danger-text">{git.error}</span>
            )
          }
          actions={
            <Button
              variant="primary"
              icon={<RefreshCw size={16} />}
              loading={syncing}
              disabled={!git.path}
              onClick={() => void syncNow()}
            >
              {syncing ? "Syncing…" : "Sync now"}
            </Button>
          }
        />
        <CardBody className="space-y-3">
          <p className="text-sm text-muted">
            Reads commits you authored with read-only Git commands. Never changes repositories or Git settings, never
            uses the network, and never stores source code or diffs. Works whether or not tracking is running.
          </p>
          {result && <SyncResult ok={result.ok}>{result.text}</SyncResult>}
        </CardBody>
        {overview.repositories.length === 0 ? (
          <div className="px-5 pb-5">
            <EmptyState title="No repositories yet">Add a scan root or a repository, then Sync now.</EmptyState>
          </div>
        ) : (
          <ul className="divide-y divide-subtle border-t border-subtle">
            {overview.repositories.map((repo) => (
              <RepositoryRow key={repo.path} repo={repo} apply={apply} />
            ))}
          </ul>
        )}
      </Card>

      <div className="grid gap-4 lg:grid-cols-2">
        <Card>
          <CardHeader
            title="Scan roots"
            description="Searched 4 levels deep. Skips node_modules, target, dist, build, .venv and similar folders, and never follows symbolic links or junctions."
          />
          <CardBody>
            <PathList
              paths={overview.scanRoots}
              empty="No scan roots."
              onRemove={(path) => void apply(() => api.removeGitScanRoot(path), "Scan root removed")}
            />
            <FolderInput label="Add scan root" onAdd={(path) => apply(() => api.addGitScanRoot(path), "Scan root added")} />
          </CardBody>
        </Card>
        <Card>
          <CardHeader title="Repositories added by hand" description="Single repositories outside your scan roots." />
          <CardBody>
            <PathList
              paths={overview.manualRepositories}
              empty="None."
              onRemove={(path) => void apply(() => api.removeGitRepository(path), "Repository removed")}
            />
            <FolderInput
              label="Add repository"
              onAdd={(path) => apply(() => api.addGitRepository(path), "Repository added")}
            />
          </CardBody>
        </Card>
      </div>

      <Card>
        <CardHeader
          title="Your Git identities"
          description="A commit is yours only when its author email is one of these and switched on. The committer never counts."
        />
        <CardBody className="space-y-5">
          <ul className="divide-y divide-subtle rounded-lg border border-subtle">
            {overview.identities.map((identity) => (
              <li key={identity.email} className="flex items-start gap-3 px-3 py-2">
                <Switch
                  className="min-w-0 flex-1"
                  checked={identity.enabled}
                  onCheckedChange={(on) => void apply(() => api.setGitIdentityEnabled(identity.email, on))}
                  label={<span className="font-mono text-sm">{identity.email}</span>}
                  description={
                    <>
                      From {identity.sources.join(", ")}
                      {!identity.enabled && !identity.userAdded && (
                        <span className="block text-warn">
                          Found in a repository&apos;s config; switch on only if it is yours.
                        </span>
                      )}
                    </>
                  }
                />
                {identity.userAdded && (
                  <IconButton
                    label={`Remove ${identity.email}`}
                    icon={<X size={14} />}
                    onClick={() => void apply(() => api.removeGitIdentity(identity.email), "Email removed")}
                  />
                )}
              </li>
            ))}
            {overview.identities.length === 0 && (
              <li className="px-3 py-2 text-sm text-muted">
                None yet; your Git config addresses are added on the first sync.
              </li>
            )}
          </ul>
          <form
            className="flex flex-wrap items-end gap-2"
            onSubmit={(e) => {
              e.preventDefault();
              if (email.trim()) void apply(() => api.addGitIdentity(email), "Email added").then((ok) => ok && setEmail(""));
            }}
          >
            <Field label="Email address" className="min-w-64 flex-1">
              <Input type="email" placeholder="me@example.com" value={email} onChange={(e) => setEmail(e.target.value)} />
            </Field>
            <Button type="submit" icon={<Plus size={16} />} disabled={!email.trim()}>
              Add email
            </Button>
          </form>
          <form
            className="flex flex-wrap items-end gap-2"
            onSubmit={(e) => {
              e.preventDefault();
              const id = Number(githubId);
              if (!Number.isSafeInteger(id) || id <= 0) {
                setIdError("Enter your numeric GitHub user id (shown on api.github.com/users/<login>).");
                return;
              }
              setIdError(null);
              void apply(() => api.addGitHubNoReplyIdentity(id, githubLogin), "GitHub no-reply addresses added").then(
                (ok) => {
                  if (ok) {
                    setGithubId("");
                    setGithubLogin("");
                  }
                },
              );
            }}
          >
            <Field label="GitHub user id" error={idError} className="w-40">
              <Input inputMode="numeric" value={githubId} onChange={(e) => setGithubId(e.target.value)} />
            </Field>
            <Field label="GitHub login" className="w-48">
              <Input value={githubLogin} onChange={(e) => setGithubLogin(e.target.value)} />
            </Field>
            <Button type="submit" icon={<Plus size={16} />} className={idError ? "mb-6" : undefined}>
              Add GitHub no-reply addresses
            </Button>
          </form>
        </CardBody>
      </Card>
    </div>
  );
}
