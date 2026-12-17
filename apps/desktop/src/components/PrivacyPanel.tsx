// Privacy settings: global title mode and rules. Moved from the Phase 1 UI unchanged,
// except that it is now collapsed by default.
import { useState } from "react";
import { api, type MatchKind, type PrivacyAction, type PrivacyPolicy } from "../api";

export function PrivacyPanel({
  policy,
  onChange,
}: {
  policy: PrivacyPolicy;
  onChange: (change: () => Promise<PrivacyPolicy>) => Promise<void>;
}) {
  const [matchKind, setMatchKind] = useState<MatchKind>("process_name");
  const [action, setAction] = useState<PrivacyAction>("exclude");
  const [pattern, setPattern] = useState("");

  return (
    <details className="mt-6 rounded-md border border-subtle bg-surface p-4">
      <summary className="cursor-pointer font-semibold">Privacy settings</summary>
      <label className="mt-2 flex items-center gap-2">
        <input
          type="checkbox"
          checked={policy.titleMode === "full"}
          onChange={(e) => onChange(() => api.setTitleMode(e.target.checked ? "full" : "redacted"))}
        />
        Record window titles (rules below still apply)
      </label>

      <ul className="mt-3 space-y-1">
        {policy.rules.map((rule) => (
          <li key={rule.id} className="flex items-center gap-2">
            <input
              type="checkbox"
              checked={rule.enabled}
              onChange={(e) => onChange(() => api.setPrivacyRuleEnabled(rule.id!, e.target.checked))}
            />
            <span className="font-mono">{rule.pattern}</span>
            <span className="text-muted">
              ({rule.matchKind.replace("_", " ")} → {rule.action === "exclude" ? "exclude" : "redact title"})
            </span>
            <button
              type="button"
              className="ml-auto text-danger-text hover:underline"
              onClick={() => onChange(() => api.deletePrivacyRule(rule.id!))}
            >
              Remove
            </button>
          </li>
        ))}
        {policy.rules.length === 0 && <li className="text-muted">No privacy rules.</li>}
      </ul>

      <form
        className="mt-3 flex flex-wrap items-center gap-2"
        onSubmit={(e) => {
          e.preventDefault();
          if (!pattern.trim()) return;
          onChange(() => api.addPrivacyRule(matchKind, pattern, action)).then(() => setPattern(""));
        }}
      >
        <select
          className="rounded border border-strong px-2 py-1"
          value={matchKind}
          onChange={(e) => setMatchKind(e.target.value as MatchKind)}
        >
          <option value="process_name">Process name</option>
          <option value="executable_path">Executable path</option>
          <option value="title_contains">Title contains</option>
        </select>
        <input
          className="min-w-48 flex-1 rounded border border-strong px-2 py-1"
          placeholder="e.g. KeePass.exe"
          value={pattern}
          onChange={(e) => setPattern(e.target.value)}
        />
        <select
          className="rounded border border-strong px-2 py-1"
          value={action}
          onChange={(e) => setAction(e.target.value as PrivacyAction)}
        >
          <option value="exclude">Exclude</option>
          <option value="redact_title">Redact title</option>
        </select>
        <button type="submit" className="rounded-md bg-accent px-3 py-1 text-accent-fg hover:bg-accent-hover">
          Add rule
        </button>
      </form>
    </details>
  );
}
