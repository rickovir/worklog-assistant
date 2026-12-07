import type { TrackerStatus } from "../api";
import { appLabel, formatTime, idleLabel, titleLabel } from "../lib/format";

export function Header({
  status,
  busy,
  onToggle,
}: {
  status: TrackerStatus;
  busy: boolean;
  onToggle: () => void;
}) {
  const { session, current } = status;
  return (
    <header className="flex items-start justify-between gap-4">
      <div className="min-w-0">
        <h1 className="text-xl font-semibold">Worklog Assistant</h1>
        <p className="mt-0.5 flex items-center gap-2 text-slate-600">
          <span
            className={`inline-block h-2 w-2 shrink-0 rounded-full ${
              session ? "animate-pulse bg-emerald-500" : "bg-slate-300"
            }`}
            aria-hidden
          />
          {session ? `Tracking since ${formatTime(session.startedAt)}` : "Not tracking"}
        </p>
        {session && (
          <p className="mt-0.5 truncate text-slate-500">
            {!current ? (
              "Waiting for the first observation…"
            ) : current.kind === "activity" ? (
              <>
                Now: <span className="font-medium text-slate-700">{appLabel(current.details)}</span>{" "}
                {titleLabel(current.details)}
              </>
            ) : (
              <>Now: idle ({idleLabel(current.reason)}) since {formatTime(current.startedAt)}</>
            )}
          </p>
        )}
      </div>
      <button
        type="button"
        onClick={onToggle}
        disabled={busy}
        className={`shrink-0 rounded-md px-4 py-2 font-medium text-white disabled:opacity-50 ${
          session ? "bg-rose-600 hover:bg-rose-700" : "bg-emerald-600 hover:bg-emerald-700"
        }`}
      >
        {session ? "Stop tracking" : "Start tracking"}
      </button>
    </header>
  );
}
