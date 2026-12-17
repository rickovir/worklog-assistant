import { useState } from "react";
import type { AppUsage as AppUsageRow } from "../api";
import { formatDuration, percent, usageLabel } from "../lib/format";

const TOP = 8;

export function AppUsage({ apps }: { apps: AppUsageRow[] }) {
  const [showAll, setShowAll] = useState(false);
  const shown = showAll ? apps : apps.slice(0, TOP);
  const max = apps[0]?.activeMs ?? 0;

  return (
    <section className="min-w-0 rounded-md border border-subtle bg-surface p-4" aria-label="Time per application">
      <h3 className="font-semibold">Applications</h3>
      {apps.length === 0 ? (
        <p className="mt-2 text-muted">No active time on this day.</p>
      ) : (
        <ul className="mt-3 space-y-2">
          {shown.map((app) => (
            <li key={`${app.kind}:${app.key}`} title={app.executablePath ?? undefined}>
              <div className="flex items-baseline gap-2">
                <span
                  className={`min-w-0 flex-1 truncate ${app.kind === "application" ? "font-medium" : "italic text-muted"}`}
                >
                  {usageLabel(app)}
                </span>
                <span className="tabular-nums">{formatDuration(app.activeMs)}</span>
                <span className="w-10 text-right tabular-nums text-muted">{percent(app.share)}</span>
              </div>
              <div className="mt-1 h-1.5 rounded-full bg-surface-2">
                <div
                  className={`h-1.5 rounded-full ${app.kind === "application" ? "bg-active" : "bg-locked"}`}
                  style={{ width: `${max > 0 ? (app.activeMs / max) * 100 : 0}%` }}
                />
              </div>
            </li>
          ))}
        </ul>
      )}
      {apps.length > TOP && (
        <button type="button" className="mt-3 text-xs text-muted underline" onClick={() => setShowAll((v) => !v)}>
          {showAll ? "Show top 8" : `Show all ${apps.length}`}
        </button>
      )}
    </section>
  );
}
