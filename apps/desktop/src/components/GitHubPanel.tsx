// GitHub connector settings (ADR-0015; UI Stage U8): connect with a token, rotate or remove
// it, choose repositories, check the token's access and Sync now. Sync is manual and works
// whether or not tracking runs. The token is sent to the app once and kept only in
// Windows Credential Manager; it is never shown again.
import { useEffect, useState } from "react";
import { GitPullRequest, KeyRound, ListChecks, Plus, RefreshCw, ShieldCheck, Trash2, X } from "lucide-react";
import {
  api,
  errorMessage,
  type EndpointCheck,
  type GitHubConnection,
  type GitHubOverview,
  type GitHubRepository,
  type GitHubSyncSummary,
  type GitHubTokenResult,
  type VisibleRepositories,
} from "../api";
import { formatTime } from "../lib/format";
import {
  Banner,
  Button,
  Card,
  CardBody,
  CardHeader,
  ConfirmDialog,
  IconButton,
  Input,
  Menu,
  SectionLabel,
  Skeleton,
  useToast,
} from "../ui";
import { AccessTable, PickList, SyncBadge, SyncResult, TokenForm, plural, useApply } from "./sources/SourceParts";

type Apply = ReturnType<typeof useApply<GitHubOverview>>;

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

function RepositoryRow({ connection, repo, apply }: { connection: GitHubConnection; repo: GitHubRepository; apply: Apply }) {
  const toast = useToast();
  const [checks, setChecks] = useState<EndpointCheck[] | null>(null);
  const [checking, setChecking] = useState(false);
  const check = async () => {
    setChecking(true);
    try {
      setChecks(await api.checkGitHubAccess(connection.sourceId, repo.fullName));
    } catch (e) {
      toast.error("Access check failed", errorMessage(e));
    } finally {
      setChecking(false);
    }
  };
  return (
    <li className="py-3" data-repository={repo.fullName}>
      <div className="flex flex-wrap items-center gap-2">
        <SyncBadge status={repo.status} />
        <span className="min-w-0 flex-1 font-mono text-sm break-all">{repo.fullName}</span>
        {repo.excluded && <span className="text-xs text-muted">Excluded; never synced</span>}
        <Button
          size="sm"
          variant="ghost"
          icon={<ShieldCheck size={14} />}
          loading={checking}
          disabled={!connection.tokenStored}
          title="Call each endpoint the sync uses once and show the permission GitHub names for it"
          onClick={() => void check()}
        >
          {checking ? "Checking…" : "Check access"}
        </Button>
        <IconButton
          label={`Stop syncing ${repo.fullName} (evidence already collected stays)`}
          icon={<X size={14} />}
          onClick={() =>
            void apply(
              () => api.setGitHubRepositorySelected(connection.sourceId, repo.fullName, false),
              "Repository removed; its evidence stays",
            )
          }
        />
      </div>
      {repo.lastSyncAt && (
        <p className="mt-1 text-xs text-muted">
          last sync {formatTime(repo.lastSyncAt)} · {plural(repo.pullRequestsSeen, "pull request", "pull requests")}{" "}
          updated · {plural(repo.itemsRecorded, "item", "items")} recorded
          {repo.lastOkAt && repo.status !== "ok" && <> · last complete sync {formatTime(repo.lastOkAt)}</>}
        </p>
      )}
      {repo.errorDetail && <p className="mt-1 text-sm text-danger-text">{repo.errorDetail}</p>}
      {checks && <AccessTable checks={checks} permissions />}
    </li>
  );
}

function ConnectionCard({
  connection,
  localRepositories,
  apply,
  onToken,
}: {
  connection: GitHubConnection;
  localRepositories: string[];
  apply: Apply;
  onToken: (result: GitHubTokenResult) => void;
}) {
  const toast = useToast();
  const [syncing, setSyncing] = useState(false);
  const [result, setResult] = useState<{ ok: boolean; text: string } | null>(null);
  const [rotating, setRotating] = useState(!connection.tokenStored);
  const [confirmRemove, setConfirmRemove] = useState(false);
  const [name, setName] = useState("");
  const [visible, setVisible] = useState<VisibleRepositories | null>(null);
  const [loading, setLoading] = useState(false);
  const chosen = new Set(connection.repositories.map((r) => r.fullName));
  const account = connection.login ?? "GitHub account";

  const syncNow = async () => {
    setSyncing(true);
    setResult(null);
    try {
      const summary = await api.syncGitHubNow(connection.sourceId);
      await apply(async () => summary.overview);
      setResult({ ok: summary.status === "ok", text: syncMessage(summary) });
    } catch (e) {
      toast.error("Sync failed", errorMessage(e));
    } finally {
      setSyncing(false);
    }
  };

  const loadVisible = async () => {
    setLoading(true);
    try {
      setVisible(await api.listGitHubRepositories(connection.sourceId));
    } catch (e) {
      toast.error("Could not list repositories", errorMessage(e));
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

  return (
    <Card data-connection={connection.sourceId}>
      <CardHeader
        icon={<GitPullRequest size={18} />}
        title={account}
        description={`github.com · connected ${formatTime(connection.createdAt)} · ${plural(connection.repositories.length, "repository", "repositories")}`}
        actions={
          <>
            <Button
              variant="primary"
              icon={<RefreshCw size={16} />}
              loading={syncing}
              disabled={!connection.tokenStored || connection.repositories.length === 0}
              onClick={() => void syncNow()}
            >
              {syncing ? "Syncing…" : "Sync now"}
            </Button>
            <Menu
              label={`More actions for ${account}`}
              items={[
                { label: "Replace token", icon: <KeyRound size={14} />, onSelect: () => setRotating(true) },
                null,
                { label: "Remove connection…", icon: <Trash2 size={14} />, danger: true, onSelect: () => setConfirmRemove(true) },
              ]}
            />
          </>
        }
      />
      <CardBody className="space-y-3">
        {!connection.tokenStored && (
          <Banner tone="warn">
            {connection.tokenError ??
              "The token is missing from Windows Credential Manager. Enter it again with Replace token."}
          </Banner>
        )}
        {rotating && (
          <div className="rounded-lg border border-subtle bg-surface-2/60 p-3">
            <p className="mb-2 text-sm font-medium">Replace token</p>
            <TokenForm
              label="Save new token"
              ariaLabel="GitHub token"
              placeholder="github_pat_…"
              onCancel={connection.tokenStored ? () => setRotating(false) : undefined}
              onSubmit={async (token) => {
                try {
                  const r = await api.replaceGitHubToken(connection.sourceId, token);
                  onToken(r);
                  setRotating(false);
                  return true;
                } catch (e) {
                  toast.error("The token was not saved", errorMessage(e));
                  return false;
                }
              }}
            />
          </div>
        )}
        {result && <SyncResult ok={result.ok}>{result.text}</SyncResult>}

        <div>
          <SectionLabel>Repositories</SectionLabel>
          <ul className="divide-y divide-subtle">
            {connection.repositories.map((repo) => (
              <RepositoryRow key={repo.fullName} connection={connection} repo={repo} apply={apply} />
            ))}
            {connection.repositories.length === 0 && (
              <li className="py-3 text-sm text-muted">No repositories chosen. Add one below, then Sync now.</li>
            )}
          </ul>
          <form
            className="mt-2 flex flex-wrap items-center gap-2"
            onSubmit={(e) => {
              e.preventDefault();
              if (name.trim()) void select(name.trim(), true).then((ok) => ok && setName(""));
            }}
          >
            <Input
              mono
              className="min-w-48 flex-1"
              aria-label="Repository to add (owner/name)"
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
            <Button type="submit" icon={<Plus size={16} />} disabled={!name.trim()}>
              Add repository
            </Button>
            <Button
              variant="ghost"
              icon={<ListChecks size={16} />}
              loading={loading}
              disabled={!connection.tokenStored}
              onClick={() => void loadVisible()}
            >
              {loading ? "Loading…" : "Choose from GitHub…"}
            </Button>
          </form>
          {visible && (
            <PickList
              complete={visible.complete}
              incompleteNote="Showing the first 1,000; add others by name."
              empty="The token can see no repositories. On GitHub, give it access to the repositories you want."
              items={visible.repositories.map((r) => ({
                key: r.fullName,
                selected: r.selected,
                tags: [...(r.private ? ["private"] : []), ...(r.fork ? ["fork"] : [])],
              }))}
              onToggle={(key, selected) => void select(key, selected)}
            />
          )}
        </div>
      </CardBody>

      <ConfirmDialog
        open={confirmRemove}
        onOpenChange={setConfirmRemove}
        title={`Remove the GitHub connection for ${connection.login ?? "this account"}?`}
        confirmLabel="Remove connection"
        danger
        onConfirm={() => apply(() => api.removeGitHubConnection(connection.sourceId), "Connection removed")}
      >
        Its token is deleted from Windows Credential Manager, and evidence that only this connection observed is
        deleted. Evidence another source also observed is kept.
      </ConfirmDialog>
    </Card>
  );
}

export function GitHubPanel({ onError }: { onError: (message: string) => void }) {
  const toast = useToast();
  const [overview, setOverview] = useState<GitHubOverview | null>(null);
  const [notice, setNotice] = useState<GitHubTokenResult | null>(null);
  const apply = useApply<GitHubOverview>(setOverview);

  useEffect(() => {
    api.getGitHubOverview().then(setOverview).catch((e) => onError(errorMessage(e)));
  }, [onError]);

  const onToken = (result: GitHubTokenResult) => {
    setOverview(result.overview);
    setNotice(result);
  };

  if (!overview) {
    return (
      <div aria-busy="true" aria-label="Loading">
        <Skeleton className="h-48 rounded-card" />
      </div>
    );
  }
  const repoCount = overview.connections.reduce((s, c) => s + c.repositories.length, 0);

  return (
    <div className="space-y-4">
      <div className="space-y-2 text-sm text-muted">
        <p className="font-medium text-fg">
          {overview.connections.length === 0
            ? "Not connected"
            : `${plural(overview.connections.length, "account", "accounts")} connected · ${plural(repoCount, "repository", "repositories")}`}
        </p>
        <p className="max-w-3xl">
          Collects, from the repositories you choose: pull requests, who wrote them, your submitted reviews, your
          comments, and review requests that ask you or that you made. Being asked to review is not counted as a
          review. Reads metadata only: never source code, diffs or file contents; other people are recorded by login,
          never by email. Text of your own pull requests, reviews and comments is{" "}
          {overview.storeOwnBodies ? "kept" : "not kept"}. Sync is manual and works whether or not tracking is running.
        </p>
      </div>

      {notice && (
        <Banner tone={notice.warnings.length > 0 ? "warn" : "info"} title={`Token for ${notice.login} saved`} onDismiss={() => setNotice(null)}>
          {notice.expires && <>It expires {notice.expires}.</>}
          {notice.warnings.map((w) => (
            <span key={w} className="block">
              {w}
            </span>
          ))}
        </Banner>
      )}

      {overview.connections.map((connection) => (
        <ConnectionCard
          key={connection.sourceId}
          connection={connection}
          localRepositories={overview.localRepositories}
          apply={apply}
          onToken={onToken}
        />
      ))}

      <Card>
        <CardHeader
          icon={<GitPullRequest size={18} />}
          title={overview.connections.length === 0 ? "Connect account" : "Connect another account"}
          description={
            <>
              Use a fine-grained personal access token with access to the chosen repositories and the repository
              permission <strong className="text-fg">Pull requests: Read</strong> (Metadata: Read is added
              automatically). The token is kept only in Windows Credential Manager and is never shown again.
            </>
          }
        />
        <CardBody>
          <TokenForm
            label="Connect"
            ariaLabel="GitHub token"
            placeholder="github_pat_…"
            onSubmit={async (token) => {
              try {
                onToken(await api.addGitHubConnection(token));
                return true;
              } catch (e) {
                toast.error("Could not connect", errorMessage(e));
                return false;
              }
            }}
          />
        </CardBody>
      </Card>
    </div>
  );
}
