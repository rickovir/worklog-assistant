// Local Git collector settings (ADR-0013): scan roots, repositories added by hand, your
// Git identities, repository status and Sync Now. Minimal by design; the development
// evidence dashboard comes in a later stage. Sync Now works whether or not tracking runs.
import { useCallback, useEffect, useState } from "react";
import { api, errorMessage, type GitOverview, type GitRepository, type GitSyncSummary } from "../api";
import { formatTime } from "../lib/format";

const STATE_LABEL: Record<GitRepository["state"], string> = {
  ok: "Synced",
  unreadable: "Unreadable",
  failed: "Failed",
  excluded: "Excluded",
  missing: "Not found",
};

const STATE_CLASS: Record<GitRepository["state"], string> = {
  ok: "bg-emerald-100 text-emerald-800",
  unreadable: "bg-rose-100 text-rose-800",
  failed: "bg-rose-100 text-rose-800",
  excluded: "bg-slate-200 text-slate-700",
  missing: "bg-amber-100 text-amber-800",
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

function PathList({
  paths,
  empty,
  onRemove,
}: {
  paths: string[];
  empty: string;
  onRemove: (path: string) => void;
}) {
  return (
    <ul className="mt-1 space-y-1">
      {paths.map((path) => (
        <li key={path} className="flex items-center gap-2">
          <span className="break-all font-mono text-xs">{path}</span>
          <button type="button" className="ml-auto shrink-0 text-rose-600 hover:underline" onClick={() => onRemove(path)}>
            Remove
          </button>
        </li>
      ))}
      {paths.length === 0 && <li className="text-slate-500">{empty}</li>}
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
        if (path.trim()) onAdd(path).then((ok) => ok && setPath(""));
      }}
    >
      <input
        className="min-w-64 flex-1 rounded border border-slate-300 px-2 py-1 font-mono text-xs"
        placeholder="C:\Users\me\source"
        value={path}
        onChange={(e) => setPath(e.target.value)}
      />
      <button
        type="button"
        className="rounded-md border border-slate-300 px-3 py-1 hover:bg-slate-100"
        onClick={() =>
          api.chooseGitFolder().then((chosen) => {
            if (chosen) setPath(chosen);
          })
        }
      >
        Browse…
      </button>
      <button type="submit" className="rounded-md bg-slate-800 px-3 py-1 text-white hover:bg-slate-900">
        {label}
      </button>
    </form>
  );
}

export function GitPanel({ onError }: { onError: (message: string) => void }) {
  const [overview, setOverview] = useState<GitOverview | null>(null);
  const [syncing, setSyncing] = useState(false);
  const [result, setResult] = useState<string | null>(null);
  const [email, setEmail] = useState("");
  const [githubId, setGithubId] = useState("");
  const [githubLogin, setGithubLogin] = useState("");

  useEffect(() => {
    api.getGitOverview().then(setOverview).catch((e) => onError(errorMessage(e)));
  }, [onError]);

  /** Applies a change; resolves to whether it succeeded. */
  const apply = useCallback(
    async (change: () => Promise<GitOverview>) => {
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

  const syncNow = async () => {
    setSyncing(true);
    setResult(null);
    try {
      const summary = await api.syncGitNow();
      setOverview(summary.overview);
      setResult(syncMessage(summary));
    } catch (e) {
      onError(errorMessage(e));
    } finally {
      setSyncing(false);
    }
  };

  if (!overview) return null;
  const { git } = overview;

  return (
    <details className="mt-6 rounded-md border border-slate-200 bg-white p-4">
      <summary className="cursor-pointer font-semibold">Local Git repositories</summary>

      <div className="mt-2 flex flex-wrap items-center gap-3">
        {git.path ? (
          <span className="text-slate-600">
            Git {git.version} <span className="font-mono text-xs">({git.path})</span>
          </span>
        ) : (
          <span className="text-rose-700">{git.error}</span>
        )}
        <button
          type="button"
          disabled={syncing || !git.path}
          className="ml-auto rounded-md bg-sky-700 px-3 py-1 text-white hover:bg-sky-800 disabled:opacity-50"
          onClick={syncNow}
        >
          {syncing ? "Syncing…" : "Sync now"}
        </button>
      </div>
      <p className="mt-1 text-xs text-slate-500">
        Reads commits you authored with read-only Git commands. Never changes repositories or Git settings, never
        uses the network, and never stores source code or diffs. Works whether or not tracking is running.
      </p>
      {result && (
        <p role="status" className="mt-2 rounded border border-slate-200 bg-slate-50 p-2">
          {result}
        </p>
      )}

      <h3 className="mt-4 font-semibold">Repositories</h3>
      <ul className="mt-1 divide-y divide-slate-100">
        {overview.repositories.map((repo) => (
          <li key={repo.path} className="py-2">
            <div className="flex flex-wrap items-center gap-2">
              <span className={`rounded px-1.5 py-0.5 text-xs ${STATE_CLASS[repo.state]}`}>{STATE_LABEL[repo.state]}</span>
              <span className="break-all font-mono text-xs">{repo.path}</span>
              {repo.manual && <span className="text-xs text-slate-500">(added by hand)</span>}
              <span className="ml-auto flex shrink-0 gap-3">
                {repo.cloneId && repo.state !== "excluded" && (
                  <button
                    type="button"
                    className="text-rose-600 hover:underline"
                    title="Delete its commits and never collect it again"
                    onClick={() => apply(() => api.excludeGitRepository(repo.cloneId!))}
                  >
                    Exclude
                  </button>
                )}
                <button
                  type="button"
                  className="text-slate-600 hover:underline"
                  title="Delete its commits and status; it is collected again if found again"
                  onClick={() => apply(() => api.forgetGitRepository(repo.path, repo.cloneId))}
                >
                  Forget
                </button>
              </span>
            </div>
            <div className="mt-0.5 text-xs text-slate-500">
              {repo.head && <>HEAD: {repo.head} · </>}
              {repo.worktreeCount > 1 && <>{repo.worktreeCount} worktrees · </>}
              last sync {formatTime(repo.lastSyncAt)}
              {repo.state === "ok" && <> · {repo.commitsAdded} new commits</>}
            </div>
            {repo.errorDetail && <p className="mt-1 text-xs text-rose-700">{repo.errorDetail}</p>}
          </li>
        ))}
        {overview.repositories.length === 0 && (
          <li className="py-2 text-slate-500">No repositories yet. Add a scan root or a repository, then Sync now.</li>
        )}
      </ul>

      <h3 className="mt-4 font-semibold">Scan roots</h3>
      <p className="text-xs text-slate-500">
        Searched 4 levels deep. Skips node_modules, target, dist, build, .venv and similar folders, and never follows
        symbolic links or junctions.
      </p>
      <PathList
        paths={overview.scanRoots}
        empty="No scan roots."
        onRemove={(path) => apply(() => api.removeGitScanRoot(path))}
      />
      <FolderInput label="Add scan root" onAdd={(path) => apply(() => api.addGitScanRoot(path))} />

      <h3 className="mt-4 font-semibold">Repositories added by hand</h3>
      <PathList
        paths={overview.manualRepositories}
        empty="None."
        onRemove={(path) => apply(() => api.removeGitRepository(path))}
      />
      <FolderInput label="Add repository" onAdd={(path) => apply(() => api.addGitRepository(path))} />

      <h3 className="mt-4 font-semibold">Your Git identities</h3>
      <p className="text-xs text-slate-500">
        A commit is yours only when its author email is one of these and switched on. The committer never counts.
      </p>
      <ul className="mt-1 space-y-1">
        {overview.identities.map((identity) => (
          <li key={identity.email} className="flex items-center gap-2">
            <input
              type="checkbox"
              checked={identity.enabled}
              onChange={(e) => apply(() => api.setGitIdentityEnabled(identity.email, e.target.checked))}
            />
            <span className="font-mono text-xs">{identity.email}</span>
            <span className="text-xs text-slate-500">({identity.sources.join(", ")})</span>
            {!identity.enabled && !identity.userAdded && (
              <span className="text-xs text-amber-700">found in a repository's config; switch on only if it is yours</span>
            )}
            {identity.userAdded && (
              <button
                type="button"
                className="ml-auto text-rose-600 hover:underline"
                onClick={() => apply(() => api.removeGitIdentity(identity.email))}
              >
                Remove
              </button>
            )}
          </li>
        ))}
        {overview.identities.length === 0 && (
          <li className="text-slate-500">None yet; your Git config addresses are added on the first sync.</li>
        )}
      </ul>
      <form
        className="mt-2 flex flex-wrap items-center gap-2"
        onSubmit={(e) => {
          e.preventDefault();
          if (email.trim()) apply(() => api.addGitIdentity(email)).then((ok) => ok && setEmail(""));
        }}
      >
        <input
          className="min-w-64 flex-1 rounded border border-slate-300 px-2 py-1"
          placeholder="me@example.com"
          value={email}
          onChange={(e) => setEmail(e.target.value)}
        />
        <button type="submit" className="rounded-md bg-slate-800 px-3 py-1 text-white hover:bg-slate-900">
          Add email
        </button>
      </form>
      <form
        className="mt-2 flex flex-wrap items-center gap-2"
        onSubmit={(e) => {
          e.preventDefault();
          const id = Number(githubId);
          if (!Number.isSafeInteger(id) || id <= 0) {
            onError("Enter your numeric GitHub user id (shown on api.github.com/users/<login>).");
            return;
          }
          apply(() => api.addGitHubNoReplyIdentity(id, githubLogin)).then((ok) => {
            if (ok) {
              setGithubId("");
              setGithubLogin("");
            }
          });
        }}
      >
        <input
          className="w-36 rounded border border-slate-300 px-2 py-1"
          placeholder="GitHub user id"
          inputMode="numeric"
          value={githubId}
          onChange={(e) => setGithubId(e.target.value)}
        />
        <input
          className="w-48 rounded border border-slate-300 px-2 py-1"
          placeholder="GitHub login"
          value={githubLogin}
          onChange={(e) => setGithubLogin(e.target.value)}
        />
        <button type="submit" className="rounded-md bg-slate-800 px-3 py-1 text-white hover:bg-slate-900">
          Add GitHub no-reply addresses
        </button>
      </form>
    </details>
  );
}
