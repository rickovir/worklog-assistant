// The day at a glance on Today: tracked, active and idle time and sessions, and one
// stacked bar of how tracked time splits into active and idle. Idle is a neutral data
// colour: it is shown, never judged.
import { Activity, Clock3, Coffee, Layers } from "lucide-react";
import type { DailySummary } from "../api";
import { formatDuration, percent } from "../lib/format";
import { Card, Dot, Stat, Tooltip } from "../ui";

const parts = [
  { key: "activeMs", label: "Active", color: "bg-active" },
  { key: "inactivityMs", label: "Idle · no input", color: "bg-idle" },
  { key: "lockedMs", label: "Idle · locked", color: "bg-locked" },
] as const;

export function SummaryCards({ summary }: { summary: DailySummary }) {
  const total = summary.trackedMs;
  return (
    <Card className="p-5" aria-label="Daily summary">
      <div className="grid grid-cols-2 gap-x-6 gap-y-4 md:grid-cols-4">
        <Stat
          label="Tracked"
          icon={<Clock3 size={13} />}
          value={formatDuration(summary.trackedMs)}
          detail={summary.unrecordedMs > 0 ? `${formatDuration(summary.unrecordedMs)} not recorded (sleep)` : undefined}
        />
        <Stat label="Active" icon={<Activity size={13} />} value={formatDuration(summary.activeMs)} />
        <Stat
          label="Idle"
          icon={<Coffee size={13} />}
          value={formatDuration(summary.idleMs)}
          detail={
            summary.idleMs > 0
              ? `${formatDuration(summary.inactivityMs)} no input · ${formatDuration(summary.lockedMs)} locked`
              : undefined
          }
        />
        <Stat
          label="Sessions"
          icon={<Layers size={13} />}
          value={String(summary.sessionCount)}
          detail={summary.interruptedCount > 0 ? `${summary.interruptedCount} interrupted` : undefined}
        />
      </div>

      {total > 0 && (
        <div className="mt-5" role="group" aria-label="Active and idle time">
          <div className="flex h-2.5 gap-0.5 overflow-hidden rounded-full bg-surface-2">
            {parts.map(({ key, label, color }) =>
              summary[key] > 0 ? (
                <Tooltip key={key} content={`${label}: ${formatDuration(summary[key])} (${percent(summary[key] / total)})`}>
                  <div
                    className={`${color} first:rounded-l-full last:rounded-r-full`}
                    style={{ width: `${(summary[key] / total) * 100}%` }}
                    aria-label={`${label}: ${formatDuration(summary[key])}`}
                    tabIndex={-1}
                  />
                </Tooltip>
              ) : null,
            )}
          </div>
          <ul className="mt-2.5 flex flex-wrap gap-x-5 gap-y-1 text-sm text-muted">
            {parts.map(({ key, label, color }) => (
              <li key={key} className="flex items-center gap-1.5">
                <Dot className={color} />
                {label} <span className="font-medium text-fg tabular-nums">{formatDuration(summary[key])}</span>
                <span className="text-faint tabular-nums">{percent(summary[key] / total)}</span>
              </li>
            ))}
          </ul>
        </div>
      )}
    </Card>
  );
}
