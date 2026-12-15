// Activity categories (ADR-0018): rules you write map an application or a window-title
// keyword to a category, and the selected day's activity time is shown by category.
// Nothing is classified until you add a rule. Rules see only what your privacy rules
// keep, several categories on one activity stay a conflict, and idle time is never
// categorized. Recorded activity and the dashboard never change.
import { useCallback, useEffect, useState } from "react";
import {
  api,
  errorMessage,
  type ActivityCategory,
  type CategoryRule,
  type CategoryRulesView,
  type RuleMatchKind,
} from "../api";
import { CATEGORY_LABEL } from "../lib/categories";

const RULE_CATEGORIES = (Object.keys(CATEGORY_LABEL) as ActivityCategory[]).filter((c) => c !== "unclassified");

const KIND_LABEL: Record<RuleMatchKind, string> = {
  process_name: "Application",
  title_keyword: "Title keyword",
};

function duration(seconds: number): string {
  const h = Math.floor(seconds / 3600);
  const m = Math.floor((seconds % 3600) / 60);
  if (h > 0) return `${h} h ${m} min`;
  if (m > 0) return `${m} min`;
  return `${seconds} s`;
}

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
    <li className="flex flex-wrap items-center gap-2 border-t border-slate-100 py-1.5 text-sm" data-rule={rule.id}>
      <label className="flex items-center gap-1">
        <input type="checkbox" checked={rule.enabled} disabled={busy} onChange={(e) => onToggle(e.target.checked)} />
        <span className="text-xs text-slate-500">{KIND_LABEL[rule.pattern.kind]}</span>
      </label>
      <span className="font-mono">{rule.pattern.value}</span>
      <span className="text-slate-400">→</span>
      <select
        className="rounded border border-slate-300 px-1 py-0.5 text-xs"
        value={rule.category}
        disabled={busy}
        onChange={(e) => onCategory(e.target.value as ActivityCategory)}
      >
        {RULE_CATEGORIES.map((c) => (
          <option key={c} value={c}>
            {CATEGORY_LABEL[c]}
          </option>
        ))}
      </select>
      {rule.origin === "starter" && <span className="text-xs text-slate-500">(starter)</span>}
      <span className="text-xs text-slate-500">
        {rule.enabled ? `${duration(Math.floor(ms / 1000))} on this day` : "off"}
      </span>
      <button
        type="button"
        className="ml-auto rounded border border-slate-200 px-2 py-0.5 text-xs"
        disabled={busy}
        onClick={onRemove}
      >
        Remove
      </button>
    </li>
  );
}

export function CategoryRulesPanel({ date, onError }: { date: string; onError: (message: string) => void }) {
  const [open, setOpen] = useState(false);
  const [view, setView] = useState<CategoryRulesView | null>(null);
  const [busy, setBusy] = useState(false);
  const [kind, setKind] = useState<RuleMatchKind>("process_name");
  const [pattern, setPattern] = useState("");
  const [category, setCategory] = useState<ActivityCategory>("development");

  const run = useCallback(
    async (call: () => Promise<CategoryRulesView>) => {
      setBusy(true);
      try {
        setView(await call());
        return true;
      } catch (err) {
        onError(errorMessage(err));
        return false;
      } finally {
        setBusy(false);
      }
    },
    [onError],
  );

  const refresh = useCallback(() => run(() => api.getCategoryRules(date)), [run, date]);

  useEffect(() => {
    if (open) void refresh();
  }, [open, refresh]);

  const add = async () => {
    if (await run(() => api.addCategoryRule(date, kind, pattern, category))) setPattern("");
  };

  const day = view?.day;
  const ruleMs = (id: number) => day?.ruleSeconds.find((r) => r.ruleId === id)?.ms ?? 0;
  const ruleName = (id: number) => view?.rules.find((r) => r.id === id)?.pattern.value ?? `rule ${id}`;

  return (
    <details
      className="mt-6 rounded-md border border-slate-200 bg-white p-4"
      onToggle={(e) => setOpen((e.currentTarget as HTMLDetailsElement).open)}
    >
      <summary className="cursor-pointer font-semibold">Activity categories</summary>
      <p className="mt-1 text-xs text-slate-500">
        Categories come only from rules you add here: an application or a window-title keyword mapped to a category.
        Rules see only what your privacy rules keep. When rules of different categories match one window, it stays a
        conflict for you to settle. Idle time is shown but never categorized. Recorded activity and the dashboard never
        change.
      </p>

      {day && (
        <div className="mt-3" data-category-totals>
          <p className="text-sm">
            {duration(day.activitySeconds)} active on {date} · {duration(day.idleSeconds)} idle (not categorized)
          </p>
          <ul className="mt-1 grid grid-cols-1 gap-x-6 text-sm sm:grid-cols-2">
            {day.categories.map((c) => (
              <li key={c.category} className="flex justify-between">
                <span>{CATEGORY_LABEL[c.category]}</span>
                <span className="text-slate-600">{duration(Math.floor(c.ms / 1000))}</span>
              </li>
            ))}
            <li className="flex justify-between text-amber-800">
              <span>Conflicting rules</span>
              <span>{duration(day.conflictSeconds)}</span>
            </li>
            <li className="flex justify-between text-slate-600">
              <span>Unclassified</span>
              <span>{duration(day.unclassifiedSeconds)}</span>
            </li>
            {day.excludedSeconds > 0 && (
              <li className="flex justify-between text-slate-500">
                <span>Excluded applications</span>
                <span>{duration(day.excludedSeconds)}</span>
              </li>
            )}
          </ul>
        </div>
      )}

      <form
        className="mt-4 flex flex-wrap items-center gap-2 text-sm"
        onSubmit={(e) => {
          e.preventDefault();
          void add();
        }}
      >
        <select
          className="rounded border border-slate-300 px-1 py-0.5"
          value={kind}
          onChange={(e) => setKind(e.target.value as RuleMatchKind)}
        >
          <option value="process_name">Application</option>
          <option value="title_keyword">Title keyword</option>
        </select>
        <input
          className="min-w-0 flex-1 rounded border border-slate-300 px-2 py-0.5"
          placeholder={kind === "process_name" ? "e.g. Zoom.exe" : "e.g. sprint planning"}
          value={pattern}
          maxLength={100}
          onChange={(e) => setPattern(e.target.value)}
        />
        <select
          className="rounded border border-slate-300 px-1 py-0.5"
          value={category}
          onChange={(e) => setCategory(e.target.value as ActivityCategory)}
        >
          {RULE_CATEGORIES.map((c) => (
            <option key={c} value={c}>
              {CATEGORY_LABEL[c]}
            </option>
          ))}
        </select>
        <button
          type="submit"
          className="rounded border border-slate-300 px-2 py-0.5"
          disabled={busy || pattern.trim() === ""}
        >
          Add rule
        </button>
      </form>

      {view && view.rules.length === 0 && (
        <p className="mt-2 text-xs text-slate-500">No rules yet: all activity time is unclassified.</p>
      )}
      <ul className="mt-2">
        {view?.rules.map((rule) => (
          <RuleRow
            key={rule.id}
            rule={rule}
            ms={ruleMs(rule.id)}
            busy={busy}
            onToggle={(enabled) => void run(() => api.setCategoryRuleEnabled(date, rule.id, enabled))}
            onCategory={(c) => void run(() => api.setCategoryRuleCategory(date, rule.id, c))}
            onRemove={() => void run(() => api.removeCategoryRule(date, rule.id))}
          />
        ))}
      </ul>

      {view && view.missingStarterRules > 0 && (
        <div className="mt-3 flex flex-wrap items-center gap-2 text-xs text-slate-600">
          <button
            type="button"
            className="rounded border border-slate-200 px-2 py-0.5"
            disabled={busy}
            onClick={() => void run(() => api.addStarterCategoryRules(date))}
          >
            Add {view.missingStarterRules} starter rules (switched off)
          </button>
          <span>A few meeting applications and review keywords. Nothing changes until you switch them on.</span>
        </div>
      )}

      {day && day.conflicts.length > 0 && (
        <div className="mt-4">
          <h3 className="text-sm font-semibold">Conflicts</h3>
          <ul className="text-xs">
            {day.conflicts.map((c) => (
              <li key={c.activityId} className="border-t border-slate-100 py-1" data-conflict={c.activityId}>
                <span>{c.processName ?? "Unknown application"}</span>
                {c.windowTitle && <span className="text-slate-500"> — {c.windowTitle}</span>}
                <span className="text-slate-500"> · {duration(c.seconds)} · </span>
                <span className="text-amber-800">{c.categories.map((x) => CATEGORY_LABEL[x]).join(" or ")}</span>
                <span className="text-slate-500"> (rules: {c.ruleIds.map(ruleName).join(", ")})</span>
              </li>
            ))}
          </ul>
        </div>
      )}

      {day && day.unclassifiedApps.length > 0 && (
        <div className="mt-4">
          <h3 className="text-sm font-semibold">Most unclassified time</h3>
          <ul className="text-xs">
            {day.unclassifiedApps.map((a) => (
              <li key={a.processName ?? ""} className="flex justify-between border-t border-slate-100 py-1">
                <span>{a.processName ?? "Unknown application"}</span>
                <span className="text-slate-500">{duration(a.seconds)}</span>
              </li>
            ))}
          </ul>
        </div>
      )}

      <div className="mt-3 text-xs">
        <button
          type="button"
          className="rounded border border-slate-200 px-2 py-0.5"
          disabled={busy}
          onClick={() => void refresh()}
        >
          Refresh
        </button>
        {busy && <span className="ml-2 text-slate-500">Loading…</span>}
      </div>
    </details>
  );
}
