import type { DailySummary } from "../api";
import { formatDuration, percent } from "../lib/format";

const parts = [
  { key: "activeMs", label: "Active", color: "bg-emerald-500" },
  { key: "inactivityMs", label: "Idle · no input", color: "bg-amber-400" },
  { key: "lockedMs", label: "Idle · locked", color: "bg-slate-400" },
] as const;

/** Active vs idle share of tracked time, as one stacked bar. */
export function Distribution({ summary }: { summary: DailySummary }) {
  const total = summary.trackedMs;
  if (total <= 0) return null;
  return (
    <section className="mt-4 rounded-md border border-slate-200 bg-white p-4" aria-label="Active and idle time">
      <div className="flex h-3 overflow-hidden rounded-full bg-slate-100">
        {parts.map(({ key, label, color }) =>
          summary[key] > 0 ? (
            <div
              key={key}
              className={color}
              style={{ width: `${(summary[key] / total) * 100}%` }}
              title={`${label}: ${formatDuration(summary[key])}`}
            />
          ) : null,
        )}
      </div>
      <ul className="mt-2 flex flex-wrap gap-x-5 gap-y-1 text-xs text-slate-600">
        {parts.map(({ key, label, color }) => (
          <li key={key} className="flex items-center gap-1.5">
            <span className={`inline-block h-2 w-2 rounded-sm ${color}`} aria-hidden />
            {label} <span className="tabular-nums text-slate-900">{formatDuration(summary[key])}</span>
            <span className="text-slate-400">{percent(summary[key] / total)}</span>
          </li>
        ))}
      </ul>
    </section>
  );
}
