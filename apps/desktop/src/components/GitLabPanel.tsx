// GitLab Self-Managed connector settings (ADR-0016): connect to an instance you name with a
// token, rotate or remove it, choose projects, check access and Sync now. Minimal by
// design; the development evidence dashboard comes in a later stage. Sync is manual and
// works whether or not tracking runs. The token is sent to the app once and kept only in
// Windows Credential Manager; it is never shown again.
import { useCallback, useEffect, useState } from "react";
import {
  api,
  errorMessage,
  type GitLabConnection,
  type GitLabEndpointCheck,
  type GitLabOverview,
  type GitLabProject,
  type GitLabSyncSummary,
  type GitLabTokenResult,
  type SyncStatus,
  type VisibleGitLabProjects,
} from "../api";
import { formatTime } from "../lib/format";

const STATUS_LABEL: Record<SyncStatus, string> = { ok: "Synced", partial: "Partly synced", failed: "Failed" };
const STATUS_CLASS: Record<SyncStatus, string> = {
  ok: "bg-emerald-100 text-emerald-800",
  partial: "bg-amber-100 text-amber-800",
  failed: "bg-rose-100 text-rose-800",
};

function plural(n: number, one: string, many: string): string {
  return `${n} ${n === 1 ? one : many}`;
}

function syncMessage(summary: GitLabSyncSummary): string {
  const sum = (f: (p: GitLabSyncSummary["projects"][number]) => number) =>
    summary.projects.reduce((total, p) => total + f(p), 0);
  const added = sum((p) => p.revisionsAdded);
  const kept = sum((p) => p.mergeRequestsKept);
  const withoutTime = sum((p) => p.approvalsWithoutTime);
  const unavailable = sum((p) => p.approvalsUnavailable);
  const failed = summary.projects.filter((p) => p.status !== "ok").length;
  const parts = [
    plural(summary.projects.length, "project", "projects"),
    plural(kept, "merge request with your activity", "merge requests with your activity"),
    `${added} new or changed ${added === 1 ? "item" : "items"} stored`,
  ];
  if (failed > 0) parts.push(`${failed} not fully synced (see below)`);
  if (withoutTime > 0)
    parts.push(`${plural(withoutTime, "approval", "approvals")} left out because GitLab gives no time for them`);
  if (unavailable > 0) parts.push(`approvals not available for ${plural(unavailable, "merge request", "merge requests")}`);
  if (summary.rateLimitRemaining !== null) parts.push(`${summary.rateLimitRemaining} API requests left`);
  const head = summary.status === "ok" ? "Sync finished" : "Sync finished with problems";
  return `${head}: ${parts.join("; ")}.${summary.errorDetail ? ` ${summary.errorDetail}` : ""}`;
}

function TokenForm({ label, onSubmit }: { label: string; onSubmit: (token: string) => Promise<boolean> }) {
  const [token, setToken] = useState("");
  const [busy, setBusy] = useState(false);
  return (
    <form
      className="mt-2 flex flex-wrap items-center gap-2"
      onSubmit={(e) => {
        e.preventDefault();
        if (!token.trim()) return;
        setBusy(true);
        onSubmit(token)
          .then((ok) => ok && setToken(""))
          .finally(() => setBusy(false));
      }}
    >
      <input
        type="password"
        autoComplete="off"
        spellCheck={false}
        aria-label="GitLab token"
        className="min-w-64 flex-1 rounded border border-slate-300 px-2 py-1 font-mono text-xs"
        placeholder="glpat-…"
        value={token}
        onChange={(e) => setToken(e.target.value)}
      />
      <button
        type="submit"
        disabled={busy || !token.trim()}
        className="rounded-md bg-slate-800 px-3 py-1 text-white hover:bg-slate-900 disabled:opacity-50"
      >
        {busy ? "Checking…" : label}
      </button>
    </form>
  );
}

function ConnectForm({ onConnected, onError }: { onConnected: (r: GitLabTokenResult) => void; onError: (m: string) => void }) {
  const [baseUrl, setBaseUrl] = useState("");
  const [token, setToken] = useState("");
  const [busy, setBusy] = useState(false);
  return (
    <form
      className="mt-2 flex flex-wrap items-center gap-2"
      onSubmit={(e) => {
        e.preventDefault();
        if (!baseUrl.trim() || !token.trim()) return;
        setBusy(true);
        api
          .addGitLabConnection(baseUrl, token)
          .then((r) => {
            onConnected(r);
            setToken("");
            setBaseUrl("");
          })
          .catch((err) => onError(errorMessage(err)))
          .finally(() => setBusy(false));
      }}
    >
      <input
        aria-label="GitLab address"
        spellCheck={false}
        className="min-w-56 flex-1 rounded border border-slate-300 px-2 py-1 font-mono text-xs"
        placeholder="https://gitlab.example.com:8443"
        value={baseUrl}
        onChange={(e) => setBaseUrl(e.target.value)}
      />
      <input
        type="password"
        autoComplete="off"
        spellCheck={false}
        aria-label="GitLab token"
        className="min-w-56 flex-1 rounded border border-slate-300 px-2 py-1 font-mono text-xs"
        placeholder="glpat-…"
        value={token}
        onChange={(e) => setToken(e.target.value)}
      />
      <button
        type="submit"
        disabled={busy || !baseUrl.trim() || !token.trim()}
        className="rounded-md bg-slate-800 px-3 py-1 text-white hover:bg-slate-900 disabled:opacity-50"
      >
        {busy ? "Checking…" : "Connect"}
      </button>
    </form>
  );
}

function AccessTable({ checks }: { checks: GitLabEndpointCheck[] }) {
  return (
    <table className="mt-1 w-full text-xs">
      <thead>
        <tr className="text-left text-slate-500">
          <th className="py-0.5 pr-2 font-normal">Endpoint</th>
          <th className="py-0.5 pr-2 font-normal">Used for</th>
          <th className="py-0.5 font-normal">Access</th>
        </tr>
      </thead>
      <tbody>
        {checks.map((check) => (
          <tr key={check.endpoint} className="align-top">
            <td className="py-0.5 pr-2 font-mono">{check.endpoint}</td>
            <td className="py-0.5 pr-2">{check.purpose}</td>
            <td className={`py-0.5 ${check.allowed ? "text-emerald-700" : "text-rose-700"}`}>
              {check.allowed ? "allowed" : (check.errorDetail ?? "refused")}
            </td>
          </tr>
        ))}
      </tbody>
    </table>
  );
}

function ProjectRow({
  connection,
  project,
  apply,
  onError,
}: {
  connection: GitLabConnection;
  project: GitLabProject;
  apply: (change: () => Promise<GitLabOverview>) => Promise<boolean>;
  onError: (message: string) => void;
}) {
  const [checks, setChecks] = useState<GitLabEndpointCheck[] | null>(null);
  const [checking, setChecking] = useState(false);
  const check = async () => {
    setChecking(true);
    try {
      setChecks(await api.checkGitLabAccess(connection.sourceId, project.path));
    } catch (e) {
      onError(errorMessage(e));
    } finally {
      setChecking(false);
    }
  };
  return (
    <li className="py-2">
      <div className="flex flex-wrap items-center gap-2">
        {project.status ? (
          <span className={`rounded px-1.5 py-0.5 text-xs ${STATUS_CLASS[project.status]}`}>
            {STATUS_LABEL[project.status]}
          </span>
        ) : (
          <span className="rounded bg-slate-100 px-1.5 py-0.5 text-xs text-slate-600">Not synced yet</span>
        )}
        <span className="font-mono text-xs">{project.path}</span>
        {project.excluded && <span className="text-xs text-slate-500">(excluded; never synced)</span>}
        <span className="ml-auto flex shrink-0 gap-3">
          <button
            type="button"
            disabled={checking || !connection.tokenStored}
            className="text-slate-600 hover:underline disabled:opacity-50"
            title="Call each endpoint the sync uses once and show whether it answered"
            onClick={check}
          >
            {checking ? "Checking…" : "Check access"}
          </button>
          <button
            type="button"
            className="text-rose-600 hover:underline"
            title="Stop syncing it; evidence already collected stays"
            onClick={() => apply(() => api.setGitLabProjectSelected(connection.sourceId, project.path, false))}
          >
            Remove
          </button>
        </span>
      </div>
      {project.lastSyncAt && (
        <div className="mt-0.5 text-xs text-slate-500">
          last sync {formatTime(project.lastSyncAt)} ·{" "}
          {plural(project.mergeRequestsSeen, "merge request", "merge requests")} updated ·{" "}
          {plural(project.itemsRecorded, "item", "items")} recorded
        </div>
      )}
      {project.errorDetail && <p className="mt-1 text-xs text-rose-700">{project.errorDetail}</p>}
      {checks && <AccessTable checks={checks} />}
    </li>
  );
}

function ConnectionCard({
  connection,
  apply,
  onError,
  onToken,
}: {
  connection: GitLabConnection;
  apply: (change: () => Promise<GitLabOverview>) => Promise<boolean>;
  onError: (message: string) => void;
  onToken: (result: GitLabTokenResult) => void;
}) {
  const [syncing, setSyncing] = useState(false);
  const [result, setResult] = useState<string | null>(null);
  const [rotating, setRotating] = useState(!connection.tokenStored);
  const [path, setPath] = useState("");
  const [visible, setVisible] = useState<VisibleGitLabProjects | null>(null);
  const [loading, setLoading] = useState(false);
  const chosen = new Set(connection.projects.map((p) => p.path));

  const syncNow = async () => {
    setSyncing(true);
    setResult(null);
    try {
      const summary = await api.syncGitLabNow(connection.sourceId);
      await apply(async () => summary.overview);
      setResult(syncMessage(summary));
    } catch (e) {
      onError(errorMessage(e));
    } finally {
      setSyncing(false);
    }
  };

  const loadVisible = async () => {
    setLoading(true);
    try {
      setVisible(await api.listGitLabProjects(connection.sourceId));
    } catch (e) {
      onError(errorMessage(e));
    } finally {
      setLoading(false);
    }
  };

  const select = (projectPath: string, selected: boolean) =>
    apply(() => api.setGitLabProjectSelected(connection.sourceId, projectPath, selected)).then((ok) => {
      if (ok && visible) {
        setVisible({
          ...visible,
          projects: visible.projects.map((p) => (p.path === projectPath ? { ...p, selected } : p)),
        });
      }
      return ok;
    });

  const remove = () => {
    const ok = window.confirm(
      `Remove the GitLab connection for ${connection.username ?? "this account"} on ${connection.instance}? ` +
        "Its token is deleted from Windows Credential Manager, and evidence that only this connection " +
        "observed is deleted. Evidence another source also observed is kept.",
    );
    if (ok) apply(() => api.removeGitLabConnection(connection.sourceId));
  };

  return (
    <div className="mt-3 rounded border border-slate-200 p-3">
      <div className="flex flex-wrap items-center gap-3">
        <span className="font-semibold">{connection.username ?? "GitLab account"}</span>
        <span className="text-xs text-slate-500">
          {connection.baseUrl ?? connection.instance} · connected {formatTime(connection.createdAt)}
        </span>
        <span className="ml-auto flex shrink-0 gap-3">
          <button type="button" className="text-slate-600 hover:underline" onClick={() => setRotating(!rotating)}>
            Replace token
          </button>
          <button type="button" className="text-rose-600 hover:underline" onClick={remove}>
            Remove connection
          </button>
          <button
            type="button"
            disabled={syncing || !connection.tokenStored || connection.projects.length === 0}
            className="rounded-md bg-sky-700 px-3 py-1 text-white hover:bg-sky-800 disabled:opacity-50"
            onClick={syncNow}
          >
            {syncing ? "Syncing…" : "Sync now"}
          </button>
        </span>
      </div>
      {!connection.tokenStored && (
        <p className="mt-2 rounded border border-amber-200 bg-amber-50 p-2 text-xs text-amber-900">
          {connection.tokenError ??
            "The token is missing from Windows Credential Manager. Enter it again with Replace token."}
        </p>
      )}
      {rotating && (
        <TokenForm
          label="Save new token"
          onSubmit={async (token) => {
            try {
              const r = await api.replaceGitLabToken(connection.sourceId, token);
              onToken(r);
              setRotating(false);
              return true;
            } catch (e) {
              onError(errorMessage(e));
              return false;
            }
          }}
        />
      )}
      {result && (
        <p role="status" className="mt-2 rounded border border-slate-200 bg-slate-50 p-2">
          {result}
        </p>
      )}

      <h4 className="mt-3 font-semibold">Projects</h4>
      <ul className="mt-1 divide-y divide-slate-100">
        {connection.projects.map((project) => (
          <ProjectRow key={project.path} connection={connection} project={project} apply={apply} onError={onError} />
        ))}
        {connection.projects.length === 0 && (
          <li className="py-2 text-slate-500">No projects chosen. Add one below, then Sync now.</li>
        )}
      </ul>
      <form
        className="mt-2 flex flex-wrap items-center gap-2"
        onSubmit={(e) => {
          e.preventDefault();
          if (path.trim()) select(path.trim(), true).then((ok) => ok && setPath(""));
        }}
      >
        <input
          className="min-w-48 flex-1 rounded border border-slate-300 px-2 py-1 font-mono text-xs"
          placeholder="group/project"
          list={`gitlab-local-${connection.sourceId}`}
          value={path}
          onChange={(e) => setPath(e.target.value)}
        />
        <datalist id={`gitlab-local-${connection.sourceId}`}>
          {connection.localProjects
            .filter((p) => !chosen.has(p))
            .map((p) => (
              <option key={p} value={p} />
            ))}
        </datalist>
        <button type="submit" className="rounded-md bg-slate-800 px-3 py-1 text-white hover:bg-slate-900">
          Add project
        </button>
        <button
          type="button"
          disabled={loading || !connection.tokenStored}
          className="rounded-md border border-slate-300 px-3 py-1 hover:bg-slate-100 disabled:opacity-50"
          onClick={loadVisible}
        >
          {loading ? "Loading…" : "Choose from GitLab…"}
        </button>
      </form>
      {visible && (
        <div className="mt-2 max-h-64 overflow-y-auto rounded border border-slate-200 p-2">
          {!visible.complete && <p className="text-xs text-amber-700">Showing the first 1,000; add others by path.</p>}
          <ul className="space-y-0.5">
            {visible.projects.map((p) => (
              <li key={p.path} className="flex items-center gap-2">
                <input type="checkbox" checked={p.selected} onChange={(e) => select(p.path, e.target.checked)} />
                <span className="font-mono text-xs">{p.path}</span>
                {p.archived && <span className="text-xs text-slate-500">archived</span>}
              </li>
            ))}
            {visible.projects.length === 0 && (
              <li className="text-xs text-slate-500">You are not a member of any project on this instance.</li>
            )}
          </ul>
        </div>
      )}
    </div>
  );
}

export function GitLabPanel({ onError }: { onError: (message: string) => void }) {
  const [overview, setOverview] = useState<GitLabOverview | null>(null);
  const [notice, setNotice] = useState<GitLabTokenResult | null>(null);

  useEffect(() => {
    api.getGitLabOverview().then(setOverview).catch((e) => onError(errorMessage(e)));
  }, [onError]);

  /** Applies a change; resolves to whether it succeeded. */
  const apply = useCallback(
    async (change: () => Promise<GitLabOverview>) => {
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

  const onToken = (result: GitLabTokenResult) => {
    setOverview(result.overview);
    setNotice(result);
  };

  if (!overview) return null;

  return (
    <details className="mt-6 rounded-md border border-slate-200 bg-white p-4">
      <summary className="cursor-pointer font-semibold">GitLab Self-Managed</summary>
      <p className="mt-2 text-xs text-slate-500">
        Collects, from the projects you choose on your GitLab instance: merge requests, who wrote them, who was asked to
        review them, your comments, and your approvals and unapprovals. Being a requested reviewer is not counted as a
        review. Reads metadata only: never source code, diffs or file contents; other people are recorded by username,
        never by email. Text of your own merge requests and comments is {overview.storeOwnBodies ? "kept" : "not kept"}.
        Sync is manual and works whether or not tracking is running.
      </p>
      <p className="mt-1 text-xs text-slate-500">
        Use a personal access token with only the <strong>read_api</strong> scope, and at least the Reporter role in the
        projects. The token is kept only in Windows Credential Manager and is never shown again; tokens of the glab
        command-line tool are never read.
      </p>

      {notice && (
        <div role="status" className="mt-2 rounded border border-slate-200 bg-slate-50 p-2 text-xs">
          Token for <strong>{notice.username}</strong> saved.
          {notice.version && <> GitLab {notice.version}.</>}
          {notice.scopes && <> Scopes: {notice.scopes.join(", ")}.</>}
          {notice.expires && <> It expires {notice.expires}.</>}
          {notice.warnings.map((w) => (
            <p key={w} className="mt-1 text-amber-800">
              {w}
            </p>
          ))}
        </div>
      )}

      {overview.connections.map((connection) => (
        <ConnectionCard
          key={connection.sourceId}
          connection={connection}
          apply={apply}
          onError={onError}
          onToken={onToken}
        />
      ))}

      <h3 className="mt-4 font-semibold">{overview.connections.length === 0 ? "Connect" : "Connect another instance or account"}</h3>
      <ConnectForm onConnected={onToken} onError={onError} />
    </details>
  );
}
