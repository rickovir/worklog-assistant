// Shared pieces of the Sources page (UI Stage U8): sync status badges, the masked token
// form, the access-check table, sync results and the "choose from the server" list.
// Presentation only; every call stays in the panel that owns it.
import { useCallback, useState, type Dispatch, type ReactNode, type SetStateAction } from "react";
import { CheckCircle2, AlertTriangle, KeyRound } from "lucide-react";
import { errorMessage, type SyncStatus } from "../../api";
import { Badge, Banner, Button, Checkbox, Input, cx, useToast, type Tone } from "../../ui";

const STATUS: Record<SyncStatus, { label: string; tone: Tone }> = {
  ok: { label: "Synced", tone: "success" },
  partial: { label: "Partly synced", tone: "warn" },
  failed: { label: "Failed", tone: "danger" },
};

export function SyncBadge({ status }: { status: SyncStatus | null }) {
  if (!status) return <Badge>Not synced yet</Badge>;
  return <Badge tone={STATUS[status].tone}>{STATUS[status].label}</Badge>;
}

export function plural(n: number, one: string, many: string): string {
  return `${n} ${n === 1 ? one : many}`;
}

/**
 * Applies a change that returns the new overview; resolves to whether it succeeded.
 * Failures are shown as a toast that stays until closed.
 */
export function useApply<T>(setOverview: Dispatch<SetStateAction<T | null>>) {
  const toast = useToast();
  return useCallback(
    async (change: () => Promise<T>, success?: string) => {
      try {
        setOverview(await change());
        if (success) toast.success(success);
        return true;
      } catch (e) {
        toast.error("The change was not saved", errorMessage(e));
        return false;
      }
    },
    [setOverview, toast],
  );
}

/** A masked token field. The token is sent once and the field is cleared on success. */
export function TokenForm({
  label,
  ariaLabel,
  placeholder,
  onSubmit,
  onCancel,
}: {
  label: string;
  ariaLabel: string;
  placeholder: string;
  onSubmit: (token: string) => Promise<boolean>;
  onCancel?: () => void;
}) {
  const [token, setToken] = useState("");
  const [busy, setBusy] = useState(false);
  return (
    <form
      className="flex flex-wrap items-center gap-2"
      onSubmit={(e) => {
        e.preventDefault();
        if (!token.trim()) return;
        setBusy(true);
        onSubmit(token)
          .then((ok) => ok && setToken(""))
          .finally(() => setBusy(false));
      }}
    >
      <div className="relative min-w-64 flex-1">
        <KeyRound size={14} className="pointer-events-none absolute top-1/2 left-2.5 -translate-y-1/2 text-faint" aria-hidden />
        <Input
          type="password"
          autoComplete="off"
          spellCheck={false}
          aria-label={ariaLabel}
          className="pl-8 font-mono"
          placeholder={placeholder}
          value={token}
          onChange={(e) => setToken(e.target.value)}
        />
      </div>
      {onCancel && (
        <Button variant="ghost" onClick={onCancel}>
          Cancel
        </Button>
      )}
      <Button type="submit" variant="primary" loading={busy} disabled={!token.trim()}>
        {busy ? "Checking…" : label}
      </Button>
    </form>
  );
}

export interface AccessCheck {
  endpoint: string;
  purpose: string;
  allowed: boolean;
  errorDetail: string | null;
  acceptedPermissions?: string | null;
}

export function AccessTable({ checks, permissions }: { checks: AccessCheck[]; permissions?: boolean }) {
  return (
    <div className="mt-2 overflow-x-auto rounded-md border border-subtle">
      <table className="w-full text-sm">
        <thead className="bg-surface-2 text-left text-xs text-muted">
          <tr>
            <th className="px-3 py-1.5 font-medium">Endpoint</th>
            <th className="px-3 py-1.5 font-medium">Used for</th>
            <th className="px-3 py-1.5 font-medium">Access</th>
            {permissions && <th className="px-3 py-1.5 font-medium">Permission GitHub names</th>}
          </tr>
        </thead>
        <tbody className="divide-y divide-subtle">
          {checks.map((check) => (
            <tr key={check.endpoint} className="align-top">
              <td className="px-3 py-1.5 font-mono text-xs">{check.endpoint}</td>
              <td className="px-3 py-1.5">{check.purpose}</td>
              <td className={cx("px-3 py-1.5", check.allowed ? "text-success" : "text-danger-text")}>
                {check.allowed ? "Allowed" : (check.errorDetail ?? "Refused")}
              </td>
              {permissions && <td className="px-3 py-1.5">{check.acceptedPermissions ?? "—"}</td>}
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

/** The outcome of the last Sync now, in words. */
export function SyncResult({ ok, children }: { ok: boolean; children: ReactNode }) {
  return (
    <div
      role="status"
      className={cx(
        "flex items-start gap-2 rounded-lg border px-4 py-3 text-sm",
        ok ? "border-success/30 bg-success-soft text-fg" : "border-warn/30 bg-warn-soft text-fg",
      )}
    >
      {ok ? (
        <CheckCircle2 size={16} className="mt-0.5 shrink-0 text-success" aria-hidden />
      ) : (
        <AlertTriangle size={16} className="mt-0.5 shrink-0 text-warn" aria-hidden />
      )}
      <p>{children}</p>
    </div>
  );
}

/** Repositories or projects the token can see, each with a checkbox to sync it. */
export function PickList({
  items,
  complete,
  incompleteNote,
  empty,
  onToggle,
}: {
  items: { key: string; selected: boolean; tags: string[] }[];
  complete: boolean;
  incompleteNote: string;
  empty: string;
  onToggle: (key: string, selected: boolean) => void;
}) {
  return (
    <div className="mt-3 space-y-2">
      {!complete && <Banner tone="info">{incompleteNote}</Banner>}
      <ul className="max-h-64 space-y-1 overflow-y-auto rounded-lg border border-subtle bg-surface-2/40 p-3">
        {items.map((item) => (
          <li key={item.key}>
            <Checkbox
              checked={item.selected}
              onChange={(e) => onToggle(item.key, e.target.checked)}
              label={
                <span className="inline-flex flex-wrap items-center gap-2">
                  <span className="font-mono text-sm">{item.key}</span>
                  {item.tags.map((t) => (
                    <Badge key={t}>{t}</Badge>
                  ))}
                </span>
              }
            />
          </li>
        ))}
        {items.length === 0 && <li className="text-sm text-muted">{empty}</li>}
      </ul>
    </div>
  );
}
