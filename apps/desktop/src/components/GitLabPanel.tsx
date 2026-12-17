// GitLab Self-Managed connector settings (ADR-0016; UI Stage U8): connect to an instance
// you name with a token, rotate or remove it, choose projects, check access and Sync now.
// Sync is manual and works whether or not tracking runs. The token is sent to the app once
// and kept only in Windows Credential Manager; it is never shown again.
import { useEffect, useState } from "react";
import { GitMerge, KeyRound, ListChecks, Plus, RefreshCw, ShieldCheck, Trash2, X } from "lucide-react";
import {
  api,
  errorMessage,
  type GitLabConnection,
  type GitLabEndpointCheck,
  type GitLabOverview,
  type GitLabProject,
  type GitLabSyncSummary,
  type GitLabTokenResult,
  type VisibleGitLabProjects,
} from "../api";
import { formatTime } from "../lib/format";
import {
  Banner,
  Button,
  Card,
  CardBody,
  CardHeader,
  ConfirmDialog,
  Field,
  IconButton,
  Input,
  Menu,
  SectionLabel,
  Skeleton,
  useToast,
} from "../ui";
import { AccessTable, PickList, SyncBadge, SyncResult, TokenForm, plural, useApply } from "./sources/SourceParts";

type Apply = ReturnType<typeof useApply<GitLabOverview>>;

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

function ConnectForm({ onConnected }: { onConnected: (r: GitLabTokenResult) => void }) {
  const toast = useToast();
  const [baseUrl, setBaseUrl] = useState("");
  const [token, setToken] = useState("");
  const [busy, setBusy] = useState(false);
  return (
    <form
      className="grid items-end gap-3 sm:grid-cols-[minmax(0,1fr)_minmax(0,1fr)_auto]"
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
          .catch((err) => toast.error("Could not connect", errorMessage(err)))
          .finally(() => setBusy(false));
      }}
    >
      <Field label="GitLab address">
        <Input
          mono
          spellCheck={false}
          placeholder="https://gitlab.example.com:8443"
          value={baseUrl}
          onChange={(e) => setBaseUrl(e.target.value)}
        />
      </Field>
      <Field label="GitLab token">
        <Input
          type="password"
          autoComplete="off"
          spellCheck={false}
          className="font-mono"
          placeholder="glpat-…"
          value={token}
          onChange={(e) => setToken(e.target.value)}
        />
      </Field>
      <Button type="submit" variant="primary" loading={busy} disabled={!baseUrl.trim() || !token.trim()}>
        {busy ? "Checking…" : "Connect"}
      </Button>
    </form>
  );
}

function ProjectRow({ connection, project, apply }: { connection: GitLabConnection; project: GitLabProject; apply: Apply }) {
  const toast = useToast();
  const [checks, setChecks] = useState<GitLabEndpointCheck[] | null>(null);
  const [checking, setChecking] = useState(false);
  const check = async () => {
    setChecking(true);
    try {
      setChecks(await api.checkGitLabAccess(connection.sourceId, project.path));
    } catch (e) {
      toast.error("Access check failed", errorMessage(e));
    } finally {
      setChecking(false);
    }
  };
  return (
    <li className="py-3" data-project-path={project.path}>
      <div className="flex flex-wrap items-center gap-2">
        <SyncBadge status={project.status} />
        <span className="min-w-0 flex-1 font-mono text-sm break-all">{project.path}</span>
        {project.excluded && <span className="text-xs text-muted">Excluded; never synced</span>}
        <Button
          size="sm"
          variant="ghost"
          icon={<ShieldCheck size={14} />}
          loading={checking}
          disabled={!connection.tokenStored}
          title="Call each endpoint the sync uses once and show whether it answered"
          onClick={() => void check()}
        >
          {checking ? "Checking…" : "Check access"}
        </Button>
        <IconButton
          label={`Stop syncing ${project.path} (evidence already collected stays)`}
          icon={<X size={14} />}
          onClick={() =>
            void apply(
              () => api.setGitLabProjectSelected(connection.sourceId, project.path, false),
              "Project removed; its evidence stays",
            )
          }
        />
      </div>
      {project.lastSyncAt && (
        <p className="mt-1 text-xs text-muted">
          last sync {formatTime(project.lastSyncAt)} ·{" "}
          {plural(project.mergeRequestsSeen, "merge request", "merge requests")} updated ·{" "}
          {plural(project.itemsRecorded, "item", "items")} recorded
        </p>
      )}
      {project.errorDetail && <p className="mt-1 text-sm text-danger-text">{project.errorDetail}</p>}
      {checks && <AccessTable checks={checks} />}
    </li>
  );
}

function ConnectionCard({
  connection,
  apply,
  onToken,
}: {
  connection: GitLabConnection;
  apply: Apply;
  onToken: (result: GitLabTokenResult) => void;
}) {
  const toast = useToast();
  const [syncing, setSyncing] = useState(false);
  const [result, setResult] = useState<{ ok: boolean; text: string } | null>(null);
  const [rotating, setRotating] = useState(!connection.tokenStored);
  const [confirmRemove, setConfirmRemove] = useState(false);
  const [path, setPath] = useState("");
  const [visible, setVisible] = useState<VisibleGitLabProjects | null>(null);
  const [loading, setLoading] = useState(false);
  const chosen = new Set(connection.projects.map((p) => p.path));
  const account = connection.username ?? "GitLab account";

  const syncNow = async () => {
    setSyncing(true);
    setResult(null);
    try {
      const summary = await api.syncGitLabNow(connection.sourceId);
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
      setVisible(await api.listGitLabProjects(connection.sourceId));
    } catch (e) {
      toast.error("Could not list projects", errorMessage(e));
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

  return (
    <Card data-connection={connection.sourceId}>
      <CardHeader
        icon={<GitMerge size={18} />}
        title={account}
        description={`${connection.baseUrl ?? connection.instance} · connected ${formatTime(connection.createdAt)} · ${plural(connection.projects.length, "project", "projects")}`}
        actions={
          <>
            <Button
              variant="primary"
              icon={<RefreshCw size={16} />}
              loading={syncing}
              disabled={!connection.tokenStored || connection.projects.length === 0}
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
              ariaLabel="GitLab token"
              placeholder="glpat-…"
              onCancel={connection.tokenStored ? () => setRotating(false) : undefined}
              onSubmit={async (token) => {
                try {
                  const r = await api.replaceGitLabToken(connection.sourceId, token);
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
          <SectionLabel>Projects</SectionLabel>
          <ul className="divide-y divide-subtle">
            {connection.projects.map((project) => (
              <ProjectRow key={project.path} connection={connection} project={project} apply={apply} />
            ))}
            {connection.projects.length === 0 && (
              <li className="py-3 text-sm text-muted">No projects chosen. Add one below, then Sync now.</li>
            )}
          </ul>
          <form
            className="mt-2 flex flex-wrap items-center gap-2"
            onSubmit={(e) => {
              e.preventDefault();
              if (path.trim()) void select(path.trim(), true).then((ok) => ok && setPath(""));
            }}
          >
            <Input
              mono
              className="min-w-48 flex-1"
              aria-label="Project to add (group/project)"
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
            <Button type="submit" icon={<Plus size={16} />} disabled={!path.trim()}>
              Add project
            </Button>
            <Button
              variant="ghost"
              icon={<ListChecks size={16} />}
              loading={loading}
              disabled={!connection.tokenStored}
              onClick={() => void loadVisible()}
            >
              {loading ? "Loading…" : "Choose from GitLab…"}
            </Button>
          </form>
          {visible && (
            <PickList
              complete={visible.complete}
              incompleteNote="Showing the first 1,000; add others by path."
              empty="You are not a member of any project on this instance."
              items={visible.projects.map((p) => ({ key: p.path, selected: p.selected, tags: p.archived ? ["archived"] : [] }))}
              onToggle={(key, selected) => void select(key, selected)}
            />
          )}
        </div>
      </CardBody>

      <ConfirmDialog
        open={confirmRemove}
        onOpenChange={setConfirmRemove}
        title={`Remove the GitLab connection for ${connection.username ?? "this account"} on ${connection.instance}?`}
        confirmLabel="Remove connection"
        danger
        onConfirm={() => apply(() => api.removeGitLabConnection(connection.sourceId), "Connection removed")}
      >
        Its token is deleted from Windows Credential Manager, and evidence that only this connection observed is
        deleted. Evidence another source also observed is kept.
      </ConfirmDialog>
    </Card>
  );
}

export function GitLabPanel({ onError }: { onError: (message: string) => void }) {
  const [overview, setOverview] = useState<GitLabOverview | null>(null);
  const [notice, setNotice] = useState<GitLabTokenResult | null>(null);
  const apply = useApply<GitLabOverview>(setOverview);

  useEffect(() => {
    api.getGitLabOverview().then(setOverview).catch((e) => onError(errorMessage(e)));
  }, [onError]);

  const onToken = (result: GitLabTokenResult) => {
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
  const projectCount = overview.connections.reduce((s, c) => s + c.projects.length, 0);

  return (
    <div className="space-y-4">
      <div className="space-y-2 text-sm text-muted">
        <p className="font-medium text-fg">
          {overview.connections.length === 0
            ? "Not connected"
            : `${plural(overview.connections.length, "connection", "connections")} · ${plural(projectCount, "project", "projects")}`}
        </p>
        <p className="max-w-3xl">
          Collects, from the projects you choose on your GitLab instance: merge requests, who wrote them, who was asked
          to review them, your comments, and your approvals and unapprovals. Being a requested reviewer is not counted
          as a review. Reads metadata only: never source code, diffs or file contents; other people are recorded by
          username, never by email. Text of your own merge requests and comments is{" "}
          {overview.storeOwnBodies ? "kept" : "not kept"}. Sync is manual and works whether or not tracking is running.
        </p>
      </div>

      {notice && (
        <Banner
          tone={notice.warnings.length > 0 ? "warn" : "info"}
          title={`Token for ${notice.username} saved`}
          onDismiss={() => setNotice(null)}
        >
          {notice.version && <>GitLab {notice.version}. </>}
          {notice.scopes && <>Scopes: {notice.scopes.join(", ")}. </>}
          {notice.expires && <>It expires {notice.expires}.</>}
          {notice.warnings.map((w) => (
            <span key={w} className="block">
              {w}
            </span>
          ))}
        </Banner>
      )}

      {overview.connections.map((connection) => (
        <ConnectionCard key={connection.sourceId} connection={connection} apply={apply} onToken={onToken} />
      ))}

      <Card>
        <CardHeader
          icon={<GitMerge size={18} />}
          title={overview.connections.length === 0 ? "Connect instance" : "Connect another instance or account"}
          description={
            <>
              Use a personal access token with only the <strong className="text-fg">read_api</strong> scope, and at
              least the Reporter role in the projects. The token is kept only in Windows Credential Manager and is never
              shown again; tokens of the glab command-line tool are never read.
            </>
          }
        />
        <CardBody>
          <ConnectForm onConnected={onToken} />
        </CardBody>
      </Card>
    </div>
  );
}
