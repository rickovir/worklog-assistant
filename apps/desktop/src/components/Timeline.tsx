import { useState } from "react";
import { ChevronRight, ListTree } from "lucide-react";
import type { DaySession, SessionStatus, TimelineEntry } from "../api";
import { appLabel, formatDuration, formatTime, idleLabel, titleLabel } from "../lib/format";
import { Badge, Card, CardBody, CardHeader, Dot, Tooltip, type Tone } from "../ui";

const statusBadge: Record<SessionStatus | "live", { label: string; tone: Tone }> = {
  live: { label: "Tracking", tone: "success" },
  active: { label: "Active elsewhere", tone: "success" },
  stopped: { label: "Stopped", tone: "neutral" },
  interrupted: { label: "Interrupted", tone: "warn" },
};

export function Timeline({ sessions }: { sessions: DaySession[] }) {
  return (
    <Card aria-label="Timeline">
      <CardHeader title="Timeline" icon={<ListTree size={18} />} description="Your tracking sessions on this day." />
      <CardBody className="space-y-2">
        {sessions.map((s, i) => (
          <SessionBlock key={s.session.id} day={s} defaultOpen={i === sessions.length - 1} />
        ))}
      </CardBody>
    </Card>
  );
}

function SessionBlock({ day, defaultOpen }: { day: DaySession; defaultOpen: boolean }) {
  const [open, setOpen] = useState(defaultOpen);
  const badge = statusBadge[day.live ? "live" : day.session.status];
  const end = day.live ? "now" : formatTime(day.endedAt);

  return (
    <div className="min-w-0 overflow-hidden rounded-lg border border-subtle">
      <button
        type="button"
        onClick={() => setOpen((v) => !v)}
        aria-expanded={open}
        className="flex w-full flex-wrap items-center gap-x-2.5 gap-y-1 px-3 py-2.5 text-left transition-colors hover:bg-surface-2"
      >
        <ChevronRight size={16} className={`shrink-0 text-faint transition-transform ${open ? "rotate-90" : ""}`} aria-hidden />
        <span className="font-semibold tabular-nums">
          {day.startsBeforeDay && <span title="Started on the previous day">← </span>}
          {formatTime(day.startedAt)}–{end}
          {day.endsAfterDay && <span title="Continues on the next day"> →</span>}
        </span>
        <Badge tone={badge.tone}>{badge.label}</Badge>
        <span className="ml-auto flex items-center gap-3 text-sm text-muted tabular-nums">
          <span className="inline-flex items-center gap-1.5">
            <Dot className="bg-active" />
            {formatDuration(day.activeMs)} active
          </span>
          <span className="inline-flex items-center gap-1.5">
            <Dot className="bg-idle" />
            {formatDuration(day.idleMs)} idle
          </span>
        </span>
      </button>
      {open &&
        (day.entries.length === 0 ? (
          <p className="border-t border-subtle px-3 py-2 text-muted">Nothing recorded yet.</p>
        ) : (
          <ol className="max-h-96 overflow-x-hidden overflow-y-auto border-t border-subtle">
            {day.entries.map((entry, i) => (
              <EntryRow key={`${i}-${entry.kind}-${entry.startedAt}`} entry={entry} />
            ))}
          </ol>
        ))}
      {open && day.session.status === "interrupted" && (
        <p className="border-t border-subtle bg-warn-soft px-3 py-2 text-sm text-warn">
          The app closed without Stop; the session ends at its last saved checkpoint and was not resumed.
        </p>
      )}
    </div>
  );
}

function EntryRow({ entry }: { entry: TimelineEntry }) {
  const when = (
    <span className="w-36 shrink-0 text-sm whitespace-nowrap text-muted tabular-nums">
      {formatTime(entry.startedAt)}–{formatTime(entry.endedAt)}
    </span>
  );
  const length = <span className="w-14 shrink-0 text-right tabular-nums">{formatDuration(entry.durationMs)}</span>;
  const row = "flex min-w-0 items-center gap-3 border-t border-subtle px-3 py-1.5 first:border-t-0";

  if (entry.kind === "gap") {
    return (
      <li className={`${row} border-dashed bg-surface-2/60 text-muted`}>
        {when}
        {length}
        <span className="min-w-0 flex-1 truncate italic">Not recorded (sleep or hibernate)</span>
      </li>
    );
  }
  if (entry.kind === "idle") {
    return (
      <li className={row}>
        {when}
        {length}
        <span className="flex min-w-0 flex-1 items-center gap-2 truncate text-muted">
          <Dot className={entry.reason === "locked" ? "bg-locked" : "bg-idle"} />
          Idle — {idleLabel(entry.reason)}
        </span>
      </li>
    );
  }
  const full = `${appLabel(entry.app)} ${titleLabel(entry.app)}`;
  return (
    <li className={row}>
      {when}
      {length}
      <Tooltip content={full}>
        <span className="min-w-0 flex-1 truncate">
          <span className="font-medium">{appLabel(entry.app)}</span> <span className="text-muted">{titleLabel(entry.app)}</span>
        </span>
      </Tooltip>
    </li>
  );
}
