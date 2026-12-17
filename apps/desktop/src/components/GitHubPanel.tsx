// GitHub connector settings (ADR-0015): connect with a token, rotate or remove it, choose
// repositories, check the token's access and Sync now. Minimal by design; the development
// evidence dashboard comes in a later stage. Sync is manual and works whether or not
// tracking runs. The token is sent to the app once and kept only in Windows Credential
// Manager; it is never shown again.
import { useCallback, useEffect, useState } from "react";
import {
  api,
  errorMessage,
  type EndpointCheck,
  type GitHubConnection,
  type GitHubOverview,
  type GitHubRepository,
  type GitHubSyncSummary,
  type GitHubTokenResult,
  type SyncStatus,
  type VisibleRepositories,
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

function syncMessage(summary: GitHubSyncSummary): string {
  const added = summary.repositories.reduce((sum, r) => sum + r.revisionsAdded, 0);
  const kept = summary.repositories.reduce((sum, r) => sum + r.pullRequestsKept, 0);
  const failed = summary.repositories.filter((r) => r.status !== "ok").length;
  const parts = [
    plural(summary.repositories.length, "repository", "repositories"),
    plural(kept, "pull request with your activity", "pull requests with your activity"),
    `${added} new or changed ${added === 1 ? "item" : "items"} stored`,
  ];
  if (failed > 0) parts.push(`${failed} not fully synced (see below)`);
  if (summary.rateLimitRemaining !== null) parts.push(`${summary.rateLimitRemaining} API requests left this hour`);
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
        aria-label="GitHub token"
        className="min-w-64 flex-1 rounded border border-slate-300 px-2 py-1 font-mono text-xs"
        placeholder="github_pat_…"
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

function AccessTable({ checks }: { checks: EndpointCheck[] }) {
  return (
    <table className="mt-1 w-full text-xs">
      <thead>
        <tr className="text-left text-slate-500">
          <th className="py-0.5 pr-2 font-normal">Endpoint</th>
          <th className="py-0.5 pr-2 font-normal">Used for</th>
          <th className="py-0.5 pr-2 font-normal">Access</th>
          <th className="py-0.5 font-normal">Permission GitHub names</th>
        </tr>
      </thead>
      <tbody>
        {checks.map((check) => (
          <tr key={check.endpoint} className="align-top">
            <td className="py-0.5 pr-2 font-mono">{check.endpoint}</td>
            <td className="py-0.5 pr-2">{check.purpose}</td>
            <td className={`py-0.5 pr-2 ${check.allowed ? "text-emerald-700" : "text-rose-700"}`}>
              {check.allowed ? "allowed" : (check.errorDetail ?? "refused")}
            </td>
            <td className="py-0.5">{check.acceptedPermissions ?? "—"}</td>
          </tr>
        ))}
      </tbody>
    </table>
  );
}

function RepositoryRow({
  connection,
  repo,
  apply,
  onError,
}: {
  connection: GitHubConnection;
  repo: GitHubRepository;
  apply: (change: () => Promise<GitHubOverview>) => Promise<boolean>;
  onError: (message: string) => void;
}) {
  const [checks, setChecks] = useState<EndpointCheck[] | null>(null);
  const [checking, setChecking] = useState(false);
  const check = async () => {
    setChecking(true);
    try {
      setChecks(await api.checkGitHubAccess(connection.sourceId, repo.fullName));
    } catch (e) {
      onError(errorMessage(e));
    } finally {
      setChecking(false);
    }
  };
  return (
    <li className="py-2">
      <div className="flex flex-wrap items-center gap-2">
        {repo.status ? (
          <span className={`rounded px-1.5 py-0.5 text-xs ${STATUS_CLASS[repo.status]}`}>{STATUS_LABEL[repo.status]}</span>
        ) : (
          <span className="rounded bg-slate-100 px-1.5 py-0.5 text-xs text-slate-600">Not synced yet</span>
        )}
        <span className="font-mono text-xs">{repo.fullName}</span>
        {repo.excluded && <span className="text-xs text-slate-500">(excluded; never synced)</span>}
        <span className="ml-auto flex shrink-0 gap-3">
          <button
            type="button"
            disabled={checking || !connection.tokenStored}
            className="text-slate-600 hover:underline disabled:opacity-50"
            title="Call each endpoint the sync uses once and show the permission GitHub names for it"
            onClick={check}
          >
            {checking ? "Checking…" : "Check access"}
          </button>
          <button
            type="button"
            className="text-rose-600 hover:underline"
            title="Stop syncing it; evidence already collected stays"
            onClick={() => apply(() => api.setGitHubRepositorySelected(connection.sourceId, repo.fullName, false))}
          >
            Remove
          </button>
        </span>
      </div>
      {repo.lastSyncAt && (
        <div className="mt-0.5 text-xs text-slate-500">
          last sync {formatTime(repo.lastSyncAt)} · {plural(repo.pullRequestsSeen, "pull request", "pull requests")}{" "}
          updated · {plural(repo.itemsRecorded, "item", "items")} recorded
          {repo.lastOkAt && repo.status !== "ok" && <> · last complete sync {formatTime(repo.lastOkAt)}</>}
        </div>
      )}
      {repo.errorDetail && <p className="mt-1 text-xs text-rose-700">{repo.errorDetail}</p>}
      {checks && <AccessTable checks={checks} />}
    </li>
  );
}

function ConnectionCard({
  connection,
  localRepositories,
  apply,
  onError,
  onToken,
}: {
  connection: GitHubConnection;
  localRepositories: string[];
  apply: (change: () => Promise<GitHubOverview>) => Promise<boolean>;
  onError: (message: string) => void;
  onToken: (result: GitHubTokenResult) => void;
}) {
  const [syncing, setSyncing] = useState(false);
  const [result, setResult] = useState<string | null>(null);
  const [rotating, setRotating] = useState(!connection.tokenStored);
  const [name, setName] = useState("");
  const [visible, setVisible] = useState<VisibleRepositories | null>(null);
  const [loading, setLoading] = useState(false);
  const chosen = new Set(connection.repositories.map((r) => r.fullName));

  const syncNow = async () => {
    setSyncing(true);
    setResult(null);
    try {
      const summary = await api.syncGitHubNow(connection.sourceId);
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
      setVisible(await api.listGitHubRepositories(connection.sourceId));
    } catch (e) {
      onError(errorMessage(e));
    } finally {
      setLoading(false);
    }
  };

  const select = (fullName: string, selected: boolean) =>
    apply(() => api.setGitHubRepositorySelected(connection.sourceId, fullName, selected)).then((ok) => {
      if (ok && visible) {
        setVisible({
          ...visible,
          repositories: visible.repositories.map((r) => (r.fullName === fullName ? { ...r, selected } : r)),
        });
      }
      return ok;
    });

  const remove = () => {
    const ok = window.confirm(
      `Remove the GitHub connection for ${connection.login ?? "this account"}? Its token is deleted from ` +
        "Windows Credential Manager, and evidence that only this connection observed is deleted. " +
        "Evidence another source also observed is kept.",
    );
    if (ok) apply(() => api.removeGitHubConnection(connection.sourceId));
  };

  return (
    <div className="mt-3 rounded border border-slate-200 p-3">
      <div className="flex flex-wrap items-center gap-3">
        <span className="font-semibold">{connection.login ?? "GitHub account"}</span>
        <span className="text-xs text-slate-500">github.com · connected {formatTime(connection.createdAt)}</span>
        <span className="ml-auto flex shrink-0 gap-3">
          <button type="button" className="text-slate-600 hover:underline" onClick={() => setRotating(!rotating)}>
            Replace token
          </button>
          <button type="button" className="text-rose-600 hover:underline" onClick={remove}>
            Remove connection
          </button>
          <button
            type="button"
            disabled={syncing || !connection.tokenStored || connection.repositories.length === 0}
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
              const r = await api.replaceGitHubToken(connection.sourceId, token);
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

      <h4 className="mt-3 font-semibold">Repositories</h4>
      <ul className="mt-1 divide-y divide-slate-100">
        {connection.repositories.map((repo) => (
          <RepositoryRow key={repo.fullName} connection={connection} repo={repo} apply={apply} onError={onError} />
        ))}
        {connection.repositories.length === 0 && (
          <li className="py-2 text-slate-500">No repositories chosen. Add one below, then Sync now.</li>
        )}
      </ul>
      <form
        className="mt-2 flex flex-wrap items-center gap-2"
        onSubmit={(e) => {
          e.preventDefault();
          if (name.trim()) select(name.trim(), true).then((ok) => ok && setName(""));
        }}
      >
        <input
          className="min-w-48 flex-1 rounded border border-slate-300 px-2 py-1 font-mono text-xs"
          placeholder="owner/name"
          list={`github-local-${connection.sourceId}`}
          value={name}
          onChange={(e) => setName(e.target.value)}
        />
        <datalist id={`github-local-${connection.sourceId}`}>
          {localRepositories
            .filter((r) => !chosen.has(r))
            .map((r) => (
              <option key={r} value={r} />
            ))}
        </datalist>
        <button type="submit" className="rounded-md bg-slate-800 px-3 py-1 text-white hover:bg-slate-900">
          Add repository
        </button>
        <button
          type="button"
          disabled={loading || !connection.tokenStored}
          className="rounded-md border border-slate-300 px-3 py-1 hover:bg-slate-100 disabled:opacity-50"
          onClick={loadVisible}
        >
          {loading ? "Loading…" : "Choose from GitHub…"}
        </button>
      </form>
      {visible && (
        <div className="mt-2 max-h-64 overflow-y-auto rounded border border-slate-200 p-2">
          {!visible.complete && (
            <p className="text-xs text-amber-700">Showing the first 1,000; add others by name.</p>
          )}
          <ul className="space-y-0.5">
            {visible.repositories.map((repo) => (
              <li key={repo.fullName} className="flex items-center gap-2">
                <input
                  type="checkbox"
                  checked={repo.selected}
                  onChange={(e) => select(repo.fullName, e.target.checked)}
                />
                <span className="font-mono text-xs">{repo.fullName}</span>
                {repo.private && <span className="text-xs text-slate-500">private</span>}
                {repo.fork && <span className="text-xs text-slate-500">fork</span>}
              </li>
            ))}
            {visible.repositories.length === 0 && (
              <li className="text-xs text-slate-500">
                The token can see no repositories. On GitHub, give it access to the repositories you want.
              </li>
            )}
          </ul>
        </div>
      )}
    </div>
  );
}

export function GitHubPanel({ onError }: { onError: (message: string) => void }) {
  const [overview, setOverview] = useState<GitHubOverview | null>(null);
  const [notice, setNotice] = useState<GitHubTokenResult | null>(null);

  useEffect(() => {
    api.getGitHubOverview().then(setOverview).catch((e) => onError(errorMessage(e)));
  }, [onError]);

  /** Applies a change; resolves to whether it succeeded. */
  const apply = useCallback(
    async (change: () => Promise<GitHubOverview>) => {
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

  const onToken = (result: GitHubTokenResult) => {
    setOverview(result.overview);
    setNotice(result);
  };

  if (!overview) return null;

  return (
    <details className="mt-6 rounded-md border border-slate-200 bg-white p-4">
      <summary className="cursor-pointer font-semibold">GitHub</summary>
      <p className="mt-2 text-xs text-slate-500">
        Collects, from the repositories you choose: pull requests, who wrote them, your submitted reviews, your
        comments, and review requests that ask you or that you made. Being asked to review is not counted as a review.
        Reads metadata only: never source code, diffs or file contents; other people are recorded by login, never by
        email. Text of your own pull requests, reviews and comments is{" "}
        {overview.storeOwnBodies ? "kept" : "not kept"}. Sync is manual and works whether or not tracking is running.
      </p>
      <p className="mt-1 text-xs text-slate-500">
        Use a fine-grained personal access token with access to the chosen repositories and the repository permission{" "}
        <strong>Pull requests: Read</strong> (Metadata: Read is added automatically). The token is kept only in Windows
        Credential Manager and is never shown again.
      </p>

      {notice && (
        <div role="status" className="mt-2 rounded border border-slate-200 bg-slate-50 p-2 text-xs">
          Token for <strong>{notice.login}</strong> saved.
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
          localRepositories={overview.localRepositories}
          apply={apply}
          onError={onError}
          onToken={onToken}
        />
      ))}

      <h3 className="mt-4 font-semibold">{overview.connections.length === 0 ? "Connect" : "Connect another account"}</h3>
      <TokenForm
        label="Connect"
        onSubmit={async (token) => {
          try {
            onToken(await api.addGitHubConnection(token));
            return true;
          } catch (e) {
            onError(errorMessage(e));
            return false;
          }
        }}
      />
    </details>
  );
}
