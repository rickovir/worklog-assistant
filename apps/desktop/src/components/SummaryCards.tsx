import type { DailySummary } from "../api";
import { formatDuration } from "../lib/format";

function Card({ label, value, detail }: { label: string; value: string; detail?: string }) {
  return (
    <div className="rounded-md border border-slate-200 bg-white p-4">
      <div className="text-xs uppercase tracking-wide text-slate-500">{label}</div>
      <div className="mt-1 text-2xl font-semibold tabular-nums">{value}</div>
      {detail && <div className="mt-0.5 text-xs text-slate-500">{detail}</div>}
    </div>
  );
}

export function SummaryCards({ summary }: { summary: DailySummary }) {
  return (
    <section className="mt-4 grid grid-cols-2 gap-3 md:grid-cols-4" aria-label="Daily summary">
      <Card
        label="Tracked"
        value={formatDuration(summary.trackedMs)}
        detail={summary.unrecordedMs > 0 ? `${formatDuration(summary.unrecordedMs)} not recorded (sleep)` : undefined}
      />
      <Card label="Active" value={formatDuration(summary.activeMs)} />
      <Card
        label="Idle"
        value={formatDuration(summary.idleMs)}
        detail={
          summary.idleMs > 0
            ? `${formatDuration(summary.inactivityMs)} no input · ${formatDuration(summary.lockedMs)} locked`
            : undefined
        }
      />
      <Card
        label="Sessions"
        value={String(summary.sessionCount)}
        detail={summary.interruptedCount > 0 ? `${summary.interruptedCount} interrupted` : undefined}
      />
    </section>
  );
}
