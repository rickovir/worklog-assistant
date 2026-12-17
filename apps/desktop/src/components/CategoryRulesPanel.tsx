// Activity categories (ADR-0018; UI Stage U7): rules you write map an application or a
// window-title keyword to a category. The rules live in Projects › Categories; the
// selected day's activity time by category, conflicts and the most unclassified time are
// on the Activity page. Nothing is classified until you add a rule. Rules see only what
// your privacy rules keep, several categories on one activity stay a conflict, and idle
// time is never categorized. Recorded activity and the dashboard never change.
import { useCallback, useEffect, useRef, useState } from "react";
import { Plus, RefreshCw, Sparkles, Trash2 } from "lucide-react";
import {
  api,
  errorMessage,
  type ActivityCategory,
  type CategoryRule,
  type CategoryRulesView,
  type RuleMatchKind,
} from "../api";
import { CATEGORY_LABEL } from "../lib/categories";
import { formatDuration, formatLongDate } from "../lib/format";
import {
  Badge,
  Banner,
  Button,
  Card,
  CardBody,
  CardHeader,
  EmptyState,
  Field,
  Input,
  Menu,
  NativeSelect,
  SectionLabel,
  Skeleton,
  Spinner,
  Switch,
  cx,
  useToast,
} from "../ui";

const RULE_CATEGORIES = (Object.keys(CATEGORY_LABEL) as ActivityCategory[]).filter((c) => c !== "unclassified");

const KIND_LABEL: Record<RuleMatchKind, string> = {
  process_name: "Application",
  title_keyword: "Title keyword",
};

const EXPLAINER =
  "Categories come only from rules you add: an application or a window-title keyword mapped to a category. Rules " +
  "see only what your privacy rules keep. When rules of different categories match one window, it stays a conflict " +
  "for you to settle. Idle time is shown but never categorized. Recorded activity and the dashboard never change.";

/** A rule to start from, chosen on the Activity page. Only fills the form. */
export interface RulePrefill {
  kind: RuleMatchKind;
  pattern: string;
  /** Changes on every request, so the same pattern can be filled twice. */
  nonce: number;
}

function seconds(s: number): string {
  return formatDuration(s * 1000);
}

/** Loads the rules and the day; `run` applies a change and keeps the returned view. */
function useCategoryRules(date: string, onError: (message: string) => void) {
  const toast = useToast();
  const [view, setView] = useState<CategoryRulesView | null>(null);
  const [busy, setBusy] = useState(false);

  const refresh = useCallback(async () => {
    setBusy(true);
    try {
      setView(await api.getCategoryRules(date));
    } catch (err) {
      onError(errorMessage(err));
    } finally {
      setBusy(false);
    }
  }, [date, onError]);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  const run = useCallback(
    async (call: () => Promise<CategoryRulesView>, success?: string) => {
      setBusy(true);
      try {
        setView(await call());
        if (success) toast.success(success);
        return true;
      } catch (err) {
        toast.error("The change was not saved", errorMessage(err));
        return false;
      } finally {
        setBusy(false);
      }
    },
    [toast],
  );

  return { view, busy, refresh, run };
}

// ----- rules (Projects › Categories) --------------------------------------------------

function RuleRow({
  rule,
  ms,
  busy,
  onToggle,
  onCategory,
  onRemove,
}: {
  rule: CategoryRule;
  ms: number;
  busy: boolean;
  onToggle: (enabled: boolean) => void;
  onCategory: (category: ActivityCategory) => void;
  onRemove: () => void;
}) {
  return (
    <li
      className={cx(
        "grid items-center gap-x-4 gap-y-2 px-5 py-3 sm:grid-cols-[auto_minmax(0,1fr)_12rem_6rem_auto]",
        !rule.enabled && "bg-surface-2/40",
      )}
      data-rule={rule.id}
    >
      <Switch
        checked={rule.enabled}
        disabled={busy}
        onCheckedChange={onToggle}
        label={<span className="sr-only">Rule {rule.pattern.value} is {rule.enabled ? "on" : "off"}</span>}
      />
      <div className="min-w-0">
        <p className={cx("truncate font-mono text-sm", rule.enabled ? "text-fg" : "text-muted")}>{rule.pattern.value}</p>
        <p className="mt-0.5 flex items-center gap-2 text-xs text-muted">
          {KIND_LABEL[rule.pattern.kind]}
          {rule.origin === "starter" && <Badge>Starter</Badge>}
        </p>
      </div>
      <NativeSelect
        size="sm"
        aria-label={`Category for ${rule.pattern.value}`}
        value={rule.category}
        disabled={busy}
        onChange={(e) => onCategory(e.target.value as ActivityCategory)}
      >
        {RULE_CATEGORIES.map((c) => (
          <option key={c} value={c}>
            {CATEGORY_LABEL[c]}
          </option>
        ))}
      </NativeSelect>
      <span className="text-right text-sm text-muted tabular-nums">
        {rule.enabled ? formatDuration(ms) : "Off"}
      </span>
      <Menu
        label={`More actions for ${rule.pattern.value}`}
        items={[{ label: "Remove rule", icon: <Trash2 size={14} />, danger: true, disabled: busy, onSelect: onRemove }]}
      />
    </li>
  );
}

export function CategoryRulesPanel({
  date,
  onError,
  prefill,
}: {
  date: string;
  onError: (message: string) => void;
  prefill?: RulePrefill | null;
}) {
  const { view, busy, refresh, run } = useCategoryRules(date, onError);
  const [kind, setKind] = useState<RuleMatchKind>("process_name");
  const [pattern, setPattern] = useState("");
  const [category, setCategory] = useState<ActivityCategory>("development");
  const patternRef = useRef<HTMLInputElement>(null);

  // A rule chosen on the Activity page fills the form; it is added only on "Add rule".
  useEffect(() => {
    if (!prefill) return;
    setKind(prefill.kind);
    setPattern(prefill.pattern);
    patternRef.current?.focus();
  }, [prefill]);

  const add = async () => {
    if (await run(() => api.addCategoryRule(date, kind, pattern, category), "Rule added")) setPattern("");
  };

  const ruleMs = (id: number) => view?.day.ruleSeconds.find((r) => r.ruleId === id)?.ms ?? 0;

  return (
    <div className="space-y-4">
      <p className="max-w-3xl text-sm text-muted">{EXPLAINER}</p>

      <Card>
        <CardHeader
          title="Add a rule"
          description="Match an application (its .exe name) or a whole word in window titles."
        />
        <CardBody>
          <form
            className="grid items-end gap-3 sm:grid-cols-[11rem_minmax(0,1fr)_13rem_auto]"
            onSubmit={(e) => {
              e.preventDefault();
              void add();
            }}
          >
            <Field label="Match">
              <NativeSelect value={kind} onChange={(e) => setKind(e.target.value as RuleMatchKind)}>
                <option value="process_name">Application</option>
                <option value="title_keyword">Title keyword</option>
              </NativeSelect>
            </Field>
            <Field label={kind === "process_name" ? "Application" : "Keyword"}>
              <Input
                ref={patternRef}
                placeholder={kind === "process_name" ? "e.g. Zoom.exe" : "e.g. sprint planning"}
                value={pattern}
                maxLength={100}
                onChange={(e) => setPattern(e.target.value)}
              />
            </Field>
            <Field label="Category">
              <NativeSelect value={category} onChange={(e) => setCategory(e.target.value as ActivityCategory)}>
                {RULE_CATEGORIES.map((c) => (
                  <option key={c} value={c}>
                    {CATEGORY_LABEL[c]}
                  </option>
                ))}
              </NativeSelect>
            </Field>
            <Button type="submit" variant="primary" icon={<Plus size={16} />} disabled={busy || pattern.trim() === ""}>
              Add rule
            </Button>
          </form>
        </CardBody>
      </Card>

      {view && view.missingStarterRules > 0 && (
        <Banner
          tone="info"
          title={`${view.missingStarterRules} starter rules available`}
          action={
            <Button
              size="sm"
              icon={<Sparkles size={14} />}
              disabled={busy}
              onClick={() => void run(() => api.addStarterCategoryRules(date), "Starter rules added, switched off")}
            >
              Add switched off
            </Button>
          }
        >
          A few meeting applications and review keywords. Nothing changes until you switch them on.
        </Banner>
      )}

      <Card>
        <CardHeader
          title="Your rules"
          description={`Time is for ${formatLongDate(date)}.`}
          actions={
            <>
              {busy && <Spinner label="Loading…" />}
              <Button size="sm" icon={<RefreshCw size={14} />} disabled={busy} onClick={() => void refresh()}>
                Refresh
              </Button>
            </>
          }
        />
        {!view ? (
          <div className="space-y-2 px-5 pb-5" aria-busy="true" aria-label="Loading">
            <Skeleton className="h-12" />
            <Skeleton className="h-12" />
          </div>
        ) : view.rules.length === 0 ? (
          <div className="px-5 pb-5">
            <EmptyState title="No rules yet">All activity time is unclassified until you add a rule.</EmptyState>
          </div>
        ) : (
          <ul className="divide-y divide-subtle border-t border-subtle">
            {view.rules.map((rule) => (
              <RuleRow
                key={rule.id}
                rule={rule}
                ms={ruleMs(rule.id)}
                busy={busy}
                onToggle={(enabled) =>
                  void run(
                    () => api.setCategoryRuleEnabled(date, rule.id, enabled),
                    enabled ? "Rule switched on" : "Rule switched off",
                  )
                }
                onCategory={(c) => void run(() => api.setCategoryRuleCategory(date, rule.id, c), "Category changed")}
                onRemove={() => void run(() => api.removeCategoryRule(date, rule.id), "Rule removed")}
              />
            ))}
          </ul>
        )}
      </Card>
    </div>
  );
}

// ----- the day by category (Activity) -------------------------------------------------

export function CategoryDayCard({
  date,
  onError,
  onCreateRule,
}: {
  date: string;
  onError: (message: string) => void;
  onCreateRule: (kind: RuleMatchKind, pattern: string) => void;
}) {
  const { view, busy, refresh } = useCategoryRules(date, onError);
  const day = view?.day.date === date ? view.day : null;
  const ruleName = (id: number) => view?.rules.find((r) => r.id === id)?.pattern.value ?? `rule ${id}`;
  const rows = day
    ? [
        ...day.categories.filter((c) => c.ms > 0).map((c) => ({ key: c.category, label: CATEGORY_LABEL[c.category], ms: c.ms, tone: "fg" })),
        ...(day.conflictSeconds > 0 ? [{ key: "conflict", label: "Conflicting rules", ms: day.conflictSeconds * 1000, tone: "warn" }] : []),
        { key: "unclassified", label: "Unclassified", ms: day.unclassifiedSeconds * 1000, tone: "muted" },
        ...(day.excludedSeconds > 0 ? [{ key: "excluded", label: "Excluded applications", ms: day.excludedSeconds * 1000, tone: "muted" }] : []),
      ]
    : [];
  const max = Math.max(1, ...rows.map((r) => r.ms));

  return (
    <Card>
      <CardHeader
        title="Activity categories"
        description="From your category rules. Idle time is shown, never categorized."
        actions={
          <>
            {busy && <Spinner label="Loading…" />}
            <Button size="sm" icon={<RefreshCw size={14} />} disabled={busy} onClick={() => void refresh()}>
              Refresh
            </Button>
          </>
        }
      />
      {!day ? (
        <div className="space-y-2 px-5 pb-5" aria-busy="true" aria-label="Loading">
          <Skeleton className="h-32" />
        </div>
      ) : (
        <CardBody className="grid gap-6 lg:grid-cols-2">
          <div data-category-totals>
            <p className="text-sm text-muted">
              <span className="font-medium text-fg">{seconds(day.activitySeconds)}</span> active ·{" "}
              {seconds(day.idleSeconds)} idle (not categorized)
            </p>
            <ul className="mt-3 space-y-2">
              {rows.map((r) => (
                <li key={r.key} className="grid grid-cols-[10rem_minmax(0,1fr)_4.5rem] items-center gap-3 text-sm">
                  <span className={cx("truncate", r.tone === "warn" ? "text-warn" : r.tone === "muted" ? "text-muted" : "text-fg")}>
                    {r.label}
                  </span>
                  <span className="h-1.5 overflow-hidden rounded-full bg-surface-2">
                    <span
                      className={cx(
                        "block h-full rounded-full",
                        r.tone === "warn" ? "bg-warn" : r.tone === "muted" ? "bg-strong" : "bg-accent",
                      )}
                      style={{ width: `${(r.ms / max) * 100}%` }}
                    />
                  </span>
                  <span className="text-right text-muted tabular-nums">{formatDuration(r.ms)}</span>
                </li>
              ))}
            </ul>
          </div>

          <div className="space-y-5">
            {day.conflicts.length > 0 && (
              <div>
                <SectionLabel className="text-warn">Conflicts</SectionLabel>
                <ul className="mt-2 divide-y divide-subtle text-sm">
                  {day.conflicts.map((c) => (
                    <li key={c.activityId} className="py-2" data-conflict={c.activityId}>
                      <p className="truncate">
                        <span className="font-medium">{c.processName ?? "Unknown application"}</span>
                        {c.windowTitle && <span className="text-muted"> — {c.windowTitle}</span>}
                      </p>
                      <p className="mt-0.5 text-xs text-muted">
                        {seconds(c.seconds)} ·{" "}
                        <span className="text-warn">{c.categories.map((x) => CATEGORY_LABEL[x]).join(" or ")}</span>{" "}
                        (rules: {c.ruleIds.map(ruleName).join(", ")})
                      </p>
                    </li>
                  ))}
                </ul>
              </div>
            )}
            <div>
              <SectionLabel>Most unclassified time</SectionLabel>
              {day.unclassifiedApps.length === 0 ? (
                <p className="mt-2 text-sm text-muted">Nothing unclassified on this day.</p>
              ) : (
                <ul className="mt-2 divide-y divide-subtle text-sm">
                  {day.unclassifiedApps.map((a) => (
                    <li key={a.processName ?? ""} className="flex items-center gap-3 py-2">
                      <span className="min-w-0 flex-1 truncate">{a.processName ?? "Unknown application"}</span>
                      <span className="text-muted tabular-nums">{seconds(a.seconds)}</span>
                      {a.processName && (
                        <Button
                          size="sm"
                          variant="ghost"
                          icon={<Plus size={14} />}
                          onClick={() => onCreateRule("process_name", a.processName!)}
                        >
                          Create rule
                        </Button>
                      )}
                    </li>
                  ))}
                </ul>
              )}
            </div>
          </div>
        </CardBody>
      )}
    </Card>
  );
}
