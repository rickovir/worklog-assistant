import { useState } from "react";
import type { DaySession, SessionStatus, TimelineEntry } from "../api";
import { appLabel, formatDuration, formatTime, idleLabel, titleLabel } from "../lib/format";

const statusBadge: Record<SessionStatus | "live", { label: string; className: string }> = {
  live: { label: "tracking", className: "bg-emerald-100 text-emerald-800" },
  active: { label: "active elsewhere", className: "bg-emerald-50 text-emerald-700" },
  stopped: { label: "stopped", className: "bg-slate-100 text-slate-700" },
  interrupted: { label: "interrupted", className: "bg-amber-100 text-amber-800" },
};

export function Timeline({ sessions }: { sessions: DaySession[] }) {
  return (
    <section className="min-w-0 rounded-md border border-slate-200 bg-white p-4" aria-label="Timeline">
      <h3 className="font-semibold">Timeline</h3>
      <div className="mt-3 space-y-3">
        {sessions.map((s, i) => (
          <SessionBlock key={s.session.id} day={s} defaultOpen={i === sessions.length - 1} />
        ))}
      </div>
    </section>
  );
}

function SessionBlock({ day, defaultOpen }: { day: DaySession; defaultOpen: boolean }) {
  const [open, setOpen] = useState(defaultOpen);
  const badge = statusBadge[day.live ? "live" : day.session.status];
  const end = day.live ? "now" : formatTime(day.endedAt);

  return (
    <div className="min-w-0 rounded-md border border-slate-200">
      <button
        type="button"
        onClick={() => setOpen((v) => !v)}
        aria-expanded={open}
        className="flex w-full flex-wrap items-center gap-x-2 gap-y-1 rounded-md px-3 py-2 text-left hover:bg-slate-50"
      >
        <span className="text-slate-400" aria-hidden>
          {open ? "▾" : "▸"}
        </span>
        <span className="font-medium tabular-nums">
          {day.startsBeforeDay && <span title="Started on the previous day">← </span>}
          {formatTime(day.startedAt)}–{end}
          {day.endsAfterDay && <span title="Continues on the next day"> →</span>}
        </span>
        <span className={`rounded px-1.5 py-0.5 text-xs ${badge.className}`}>{badge.label}</span>
        <span className="ml-auto text-xs text-slate-500 tabular-nums">
          {formatDuration(day.activeMs)} active · {formatDuration(day.idleMs)} idle
        </span>
      </button>
      {open &&
        (day.entries.length === 0 ? (
          <p className="border-t border-slate-100 px-3 py-2 text-slate-500">Nothing recorded yet.</p>
        ) : (
          <ol className="max-h-96 overflow-x-hidden overflow-y-auto border-t border-slate-100">
            {day.entries.map((entry, i) => (
              <EntryRow key={`${i}-${entry.kind}-${entry.startedAt}`} entry={entry} />
            ))}
          </ol>
        ))}
      {open && day.session.status === "interrupted" && (
        <p className="border-t border-slate-100 px-3 py-1.5 text-xs text-amber-800">
          The app closed without Stop; the session ends at its last saved checkpoint and was not resumed.
        </p>
      )}
    </div>
  );
}

function EntryRow({ entry }: { entry: TimelineEntry }) {
  const when = (
    <span className="w-40 shrink-0 whitespace-nowrap tabular-nums text-slate-500">
      {formatTime(entry.startedAt)}–{formatTime(entry.endedAt)}
    </span>
  );
  const length = <span className="w-14 shrink-0 text-right tabular-nums">{formatDuration(entry.durationMs)}</span>;

  if (entry.kind === "gap") {
    return (
      <li className="flex min-w-0 gap-3 border-t border-dashed border-slate-200 bg-slate-50 px-3 py-1 text-slate-400 first:border-t-0">
        {when}
        {length}
        <span className="min-w-0 flex-1 truncate italic">Not recorded (sleep or hibernate)</span>
      </li>
    );
  }
  return (
    <li className="flex min-w-0 gap-3 border-t border-slate-100 px-3 py-1 first:border-t-0">
      {when}
      {length}
      {entry.kind === "activity" ? (
        <span className="min-w-0 flex-1 truncate" title={`${appLabel(entry.app)} ${titleLabel(entry.app)}`}>
          <span className="font-medium">{appLabel(entry.app)}</span>{" "}
          <span className="text-slate-600">{titleLabel(entry.app)}</span>
        </span>
      ) : (
        <span className="min-w-0 flex-1 truncate text-slate-500">Idle — {idleLabel(entry.reason)}</span>
      )}
    </li>
  );
}
