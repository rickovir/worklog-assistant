// Jira Cloud connection (ADR-0022, Stage 13.2): connect one site with an API token, check
// access, judge the ticket query by the tickets it finds, replace or remove the token.
// Everything here only reads from Jira; worklogs are posted in Log to Jira and
// removed on the Review page. The token is
// sent to the app once and kept only in Windows Credential Manager; it is never shown again.
import { useEffect, useState } from "react";
import { KeyRound, ListChecks, ShieldCheck, Ticket, Trash2 } from "lucide-react";
import {
  api,
  errorMessage,
  type JiraAccess,
  type JiraConnection,
  type JiraOverview,
  type JiraTickets,
  type JiraTokenKind,
  type JiraTokenResult,
} from "../api";
import { dateKey, formatLongDate } from "../lib/format";
import {
  Banner,
  Button,
  Card,
  CardBody,
  CardHeader,
  ConfirmDialog,
  Disclosure,
  Field,
  Input,
  Menu,
  SectionLabel,
  SegmentedControl,
  Skeleton,
  Textarea,
} from "../ui";
import { AccessTable, plural, useApply } from "./sources/SourceParts";

type Apply = ReturnType<typeof useApply<JiraOverview>>;

// ----- token fields (connect and replace) ----------------------------------------------

interface EnteredToken {
  token: string;
  kind: JiraTokenKind;
  cloudId: string;
}

const NO_TOKEN: EnteredToken = { token: "", kind: "scoped", cloudId: "" };

/** The cloud ID as sent: only for a token with scopes, and only when entered. */
const cloudIdOf = (t: EnteredToken) => (t.kind === "scoped" && t.cloudId.trim() ? t.cloudId.trim() : null);

function TokenFields({ value, onChange }: { value: EnteredToken; onChange: (value: EnteredToken) => void }) {
  return (
    <div className="space-y-3">
      <div className="flex flex-col items-start gap-1">
        <span className="text-sm font-medium text-fg">Kind of token</span>
        <SegmentedControl<JiraTokenKind>
          label="Kind of token"
          size="sm"
          value={value.kind}
          onChange={(kind) => onChange({ ...value, kind })}
          options={[
            { value: "scoped", label: "With scopes (recommended)" },
            { value: "classic", label: "Without scopes" },
          ]}
        />
        {value.kind === "scoped" ? (
          <p className="max-w-3xl text-xs text-muted">
            Select the scopes <strong className="font-mono text-fg">read:jira-user</strong>,{" "}
            <strong className="font-mono text-fg">read:jira-work</strong> and{" "}
            <strong className="font-mono text-fg">write:jira-work</strong>. The last one is needed only to post and
            remove worklogs.
          </p>
        ) : (
          <p className="max-w-3xl text-xs text-warn">
            A token without scopes can do everything your Jira account can. Prefer one with scopes.
          </p>
        )}
      </div>
      <Field label="API token">
        <Input
          type="password"
          autoComplete="off"
          spellCheck={false}
          className="font-mono"
          placeholder="ATATT…"
          value={value.token}
          onChange={(e) => onChange({ ...value, token: e.target.value })}
        />
      </Field>
      {value.kind === "scoped" && (
        <Disclosure summary="Enter the cloud ID by hand">
          <Field
            label="Cloud ID (optional)"
            hint="Normally found from the site address. If that fails, copy it from admin.atlassian.com (Apps > Sites): it follows /s/ in the address bar."
          >
            <Input
              mono
              spellCheck={false}
              autoComplete="off"
              value={value.cloudId}
              onChange={(e) => onChange({ ...value, cloudId: e.target.value })}
            />
          </Field>
        </Disclosure>
      )}
    </div>
  );
}

function ConnectForm({ onToken }: { onToken: (result: JiraTokenResult) => void }) {
  const [site, setSite] = useState("");
  const [email, setEmail] = useState("");
  const [token, setToken] = useState(NO_TOKEN);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const ready = Boolean(site.trim() && email.trim() && token.token.trim());
  return (
    <form
      className="space-y-3"
      onSubmit={(e) => {
        e.preventDefault();
        if (!ready || busy) return;
        setBusy(true);
        setError(null);
        // On success the form is replaced by the connection, and the token with it.
        api
          .addJiraConnection(site, email, token.token, token.kind, cloudIdOf(token))
          .then(onToken)
          .catch((err) => setError(errorMessage(err)))
          .finally(() => setBusy(false));
      }}
    >
      <div className="grid gap-3 sm:grid-cols-2">
        <Field label="Jira site">
          <Input
            mono
            spellCheck={false}
            placeholder="your-site.atlassian.net"
            value={site}
            onChange={(e) => setSite(e.target.value)}
          />
        </Field>
        <Field label="Email address of your Atlassian account">
          <Input
            type="email"
            autoComplete="off"
            spellCheck={false}
            placeholder="you@example.com"
            value={email}
            onChange={(e) => setEmail(e.target.value)}
          />
        </Field>
      </div>
      <TokenFields value={token} onChange={setToken} />
      {error && (
        <Banner tone="danger" title="Could not connect">
          {error}
        </Banner>
      )}
      <Button type="submit" variant="primary" loading={busy} disabled={!ready}>
        {busy ? "Checking…" : "Connect"}
      </Button>
    </form>
  );
}

function ReplaceForm({
  connection,
  onToken,
  onCancel,
}: {
  connection: JiraConnection;
  onToken: (result: JiraTokenResult) => void;
  onCancel?: () => void;
}) {
  const [token, setToken] = useState<EnteredToken>({ ...NO_TOKEN, kind: connection.tokenKind });
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  return (
    <form
      className="space-y-3 rounded-lg border border-subtle bg-surface-2/60 p-3"
      onSubmit={(e) => {
        e.preventDefault();
        if (!token.token.trim() || busy) return;
        setBusy(true);
        setError(null);
        api
          .replaceJiraToken(token.token, token.kind, cloudIdOf(token))
          .then((result) => {
            setToken({ ...NO_TOKEN, kind: token.kind });
            onToken(result);
          })
          .catch((err) => setError(errorMessage(err)))
          .finally(() => setBusy(false));
      }}
    >
      <p className="text-sm font-medium">Replace token</p>
      <p className="text-sm text-muted">The new token must belong to the same account, {connection.email}.</p>
      <TokenFields value={token} onChange={setToken} />
      {error && (
        <Banner tone="danger" title="The token was not saved">
          {error}
        </Banner>
      )}
      <div className="flex flex-wrap gap-2">
        <Button type="submit" variant="primary" loading={busy} disabled={!token.token.trim()}>
          {busy ? "Checking…" : "Save new token"}
        </Button>
        {onCancel && (
          <Button variant="ghost" onClick={onCancel}>
            Cancel
          </Button>
        )}
      </div>
    </form>
  );
}

// ----- access check ----------------------------------------------------------------------

function AccessResult({ access }: { access: JiraAccess }) {
  return (
    <div className="space-y-2">
      <SectionLabel>Access</SectionLabel>
      {access.warnings.map((warning) => (
        <Banner key={warning} tone="warn">
          {warning}
        </Banner>
      ))}
      <AccessTable checks={access.endpoints} />
      <p className="text-xs text-muted">
        {access.timeTracking === true && "Time tracking is on. "}
        This check only reads, so it cannot tell whether the token may add worklogs. For a token with scopes that takes{" "}
        <span className="font-mono">write:jira-work</span>.
      </p>
    </div>
  );
}

// ----- tickets ---------------------------------------------------------------------------

function TicketTable({ tickets }: { tickets: JiraTickets["tickets"] }) {
  return (
    <div className="max-h-96 overflow-auto rounded-md border border-subtle">
      <table className="w-full text-sm">
        <thead className="sticky top-0 bg-surface-2 text-left text-xs text-muted">
          <tr>
            <th className="px-3 py-1.5 font-medium">Ticket</th>
            <th className="px-3 py-1.5 font-medium">Summary</th>
            <th className="px-3 py-1.5 font-medium">Type</th>
            <th className="px-3 py-1.5 font-medium">Status</th>
          </tr>
        </thead>
        <tbody className="divide-y divide-subtle">
          {tickets.map((ticket) => (
            <tr key={ticket.key} className="align-top">
              <td className="px-3 py-1.5 font-mono text-xs whitespace-nowrap">{ticket.key}</td>
              <td className="min-w-48 px-3 py-1.5 break-words">
                {ticket.summary}
                {ticket.parentKey && (
                  <span className="block text-xs text-muted">
                    in {ticket.parentKey} {ticket.parentSummary}
                  </span>
                )}
              </td>
              <td className="px-3 py-1.5 whitespace-nowrap">{ticket.issueType ?? "—"}</td>
              <td className="px-3 py-1.5 whitespace-nowrap">{ticket.status ?? "—"}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

function TicketQuery({
  connection,
  defaultQuery,
  ticketLimit,
  apply,
}: {
  connection: JiraConnection;
  defaultQuery: string;
  ticketLimit: number;
  apply: Apply;
}) {
  const [query, setQuery] = useState(connection.query);
  const [found, setFound] = useState<{ query: string; result: JiraTickets } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const [saving, setSaving] = useState(false);
  const text = query.trim();
  const changed = text !== connection.query;

  const show = async () => {
    setLoading(true);
    setError(null);
    try {
      setFound({ query: text, result: await api.listJiraTickets(text) });
    } catch (e) {
      setFound(null);
      setError(errorMessage(e));
    } finally {
      setLoading(false);
    }
  };

  const save = async () => {
    setSaving(true);
    await apply(() => api.setJiraQuery(text), "Ticket query saved");
    setSaving(false);
  };

  return (
    <div className="space-y-3">
      <SectionLabel>Tickets</SectionLabel>
      <Field
        label="Ticket query (JQL)"
        hint="The tickets your work can be logged to. Show the tickets to see whether it finds the right ones, then save it."
        trailing={changed ? "Not saved" : undefined}
      >
        <Textarea
          rows={3}
          spellCheck={false}
          maxLength={2000}
          className="font-mono text-sm"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
        />
      </Field>
      <div className="flex flex-wrap items-center gap-2">
        <Button
          icon={<ListChecks size={16} />}
          loading={loading}
          disabled={!connection.tokenStored || !text}
          onClick={() => void show()}
        >
          {loading ? "Loading…" : "Show tickets"}
        </Button>
        <Button variant="primary" loading={saving} disabled={!changed || !text} onClick={() => void save()}>
          Save query
        </Button>
        {text !== defaultQuery && (
          <Button variant="ghost" onClick={() => setQuery(defaultQuery)}>
            Use the default query
          </Button>
        )}
      </div>
      {error && (
        <Banner tone="danger" title="Could not list tickets">
          {error}
        </Banner>
      )}
      {found && (
        <div className="space-y-2">
          {!found.result.complete && (
            <Banner tone="warn" title={`Only the first ${found.result.tickets.length} tickets are listed`}>
              The query finds more than the limit of {ticketLimit}, and the rest is left out. Narrow the query so that
              the tickets you work on are among them.
            </Banner>
          )}
          <p className="text-sm text-muted" role="status">
            {found.result.complete
              ? `${plural(found.result.tickets.length, "ticket", "tickets")} found.`
              : `More than ${found.result.tickets.length} tickets found.`}
            {found.query !== text && " The query has changed since; show the tickets again."}
          </p>
          {found.result.tickets.length > 0 ? (
            <TicketTable tickets={found.result.tickets} />
          ) : (
            <p className="rounded-md border border-dashed border-strong px-3 py-4 text-sm text-muted">
              This query finds no tickets. Check it in Jira&apos;s own issue search, or use the default query.
            </p>
          )}
        </div>
      )}
    </div>
  );
}

// ----- panel -----------------------------------------------------------------------------

function ConnectionCard({
  connection,
  overview,
  access,
  setAccess,
  apply,
  onToken,
  onRemoved,
}: {
  connection: JiraConnection;
  overview: JiraOverview;
  access: JiraAccess | null;
  setAccess: (access: JiraAccess | null) => void;
  apply: Apply;
  onToken: (result: JiraTokenResult) => void;
  onRemoved: () => void;
}) {
  const [checking, setChecking] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [replacing, setReplacing] = useState(!connection.tokenStored);
  const [confirmRemove, setConfirmRemove] = useState(false);

  const check = async () => {
    setChecking(true);
    setError(null);
    try {
      setAccess(await api.checkJiraAccess());
    } catch (e) {
      setAccess(null);
      setError(errorMessage(e));
    } finally {
      setChecking(false);
    }
  };

  return (
    <Card>
      <CardHeader
        icon={<Ticket size={18} />}
        title={connection.site}
        description={`${[connection.accountName, connection.email].filter(Boolean).join(" · ")} · token ${
          connection.tokenKind === "scoped" ? "with" : "without"
        } scopes · connected ${formatLongDate(dateKey(new Date(connection.createdAt)))}`}
        actions={
          <>
            <Button
              icon={<ShieldCheck size={16} />}
              loading={checking}
              disabled={!connection.tokenStored}
              title="Make each request the app reads with once and show whether it answered"
              onClick={() => void check()}
            >
              {checking ? "Checking…" : "Check access"}
            </Button>
            <Menu
              label={`More actions for ${connection.site}`}
              items={[
                { label: "Replace token", icon: <KeyRound size={14} />, onSelect: () => setReplacing(true) },
                null,
                { label: "Remove connection…", icon: <Trash2 size={14} />, danger: true, onSelect: () => setConfirmRemove(true) },
              ]}
            />
          </>
        }
      />
      <CardBody className="space-y-4">
        {!connection.tokenStored && (
          <Banner tone="warn">
            {connection.tokenError
              ? `The token could not be read from Windows Credential Manager: ${connection.tokenError}.`
              : "The token is missing from Windows Credential Manager. Enter it again below, or remove the connection."}
          </Banner>
        )}
        {replacing && (
          <ReplaceForm
            connection={connection}
            onCancel={connection.tokenStored ? () => setReplacing(false) : undefined}
            onToken={(result) => {
              setError(null);
              onToken(result);
              setReplacing(!result.overview.connection?.tokenStored);
            }}
          />
        )}
        {error && (
          <Banner tone="danger" title="Access check failed">
            {error}
          </Banner>
        )}
        {access && <AccessResult access={access} />}
        <TicketQuery
          connection={connection}
          defaultQuery={overview.defaultQuery}
          ticketLimit={overview.ticketLimit}
          apply={apply}
        />
      </CardBody>

      <ConfirmDialog
        open={confirmRemove}
        onOpenChange={setConfirmRemove}
        title={`Remove the Jira connection to ${connection.site}?`}
        confirmLabel="Remove connection"
        danger
        onConfirm={async () => {
          const removed = await apply(() => api.removeJiraConnection(), "Connection removed");
          if (removed) onRemoved();
          return removed;
        }}
      >
        Its token is deleted from Windows Credential Manager, and your ticket query is forgotten. Nothing changes in
        Jira, and the app keeps its record of worklogs it posted.
      </ConfirmDialog>
    </Card>
  );
}

export function JiraPanel({ onError }: { onError: (message: string) => void }) {
  const [overview, setOverview] = useState<JiraOverview | null>(null);
  const [access, setAccess] = useState<JiraAccess | null>(null);
  const apply = useApply<JiraOverview>(setOverview);

  useEffect(() => {
    api.getJiraOverview().then(setOverview).catch((e) => onError(errorMessage(e)));
  }, [onError]);

  const onToken = (result: JiraTokenResult) => {
    setOverview(result.overview);
    setAccess(result.access);
  };

  if (!overview) {
    return (
      <div aria-busy="true" aria-label="Loading">
        <Skeleton className="h-48 rounded-card" />
      </div>
    );
  }
  const { connection } = overview;

  return (
    <div className="space-y-4">
      <div className="space-y-2 text-sm text-muted">
        <p className="font-medium text-fg">{connection ? "Connected" : "Not connected"}</p>
        <p className="max-w-3xl">
          Lists your tickets on one Jira Cloud site, so that approved entries can be logged to them with Log to Jira on
          the Review page. The app reads each ticket&apos;s key, summary, type, status, parent and worklogs, never its
          description or comments. It changes one thing in Jira: it adds the worklogs you confirm, and removes one of
          those when you ask. Tickets are not stored.
        </p>
      </div>

      {connection ? (
        <ConnectionCard
          key={connection.createdAt}
          connection={connection}
          overview={overview}
          access={access}
          setAccess={setAccess}
          apply={apply}
          onToken={onToken}
          onRemoved={() => setAccess(null)}
        />
      ) : (
        <Card>
          <CardHeader
            icon={<Ticket size={18} />}
            title="Connect Jira site"
            description="Create an API token in your Atlassian account settings (Security > API tokens). It is kept only in Windows Credential Manager and is never shown again."
          />
          <CardBody>
            <ConnectForm onToken={onToken} />
          </CardBody>
        </Card>
      )}
    </div>
  );
}
