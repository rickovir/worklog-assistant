// Window context (ADR-0017): which project each foreground window of the selected day
// points at, read from the application name and window title only (after your privacy
// rules), and why when it could not be decided. Nothing is guessed from timing, and
// ambiguous matches are never decided for you. Assigning an activity by hand wins over
// every rule; it never changes the recorded activity.
import { useCallback, useEffect, useState } from "react";
import { api, errorMessage, type ActivityContext, type Project, type WindowContextDay } from "../api";

const BASIS_LABEL = {
  manual: "assigned by you",
  repository: "repository in title",
  folderAlias: "folder alias",
  titleKeyword: "title keyword",
} as const;

const STATUS_CLASS = {
  resolved: "bg-emerald-50 text-emerald-800",
  ambiguous: "bg-amber-50 text-amber-800",
  unresolved: "bg-slate-100 text-slate-600",
} as const;

type Filter = "all" | "resolved" | "ambiguous" | "unresolved";

function duration(seconds: number): string {
  const h = Math.floor(seconds / 3600);
  const m = Math.floor((seconds % 3600) / 60);
  if (h > 0) return `${h} h ${m} min`;
  if (m > 0) return `${m} min`;
  return `${seconds} s`;
}

function time(timestamp: string): string {
  return new Date(timestamp).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
}

function windowLabel(activity: ActivityContext): string {
  if (activity.titleState === "excluded") return "Excluded application";
  const app = activity.processName ?? "Unknown application";
  if (activity.windowTitle) return `${app} — ${activity.windowTitle}`;
  if (activity.titleState === "redacted") return `${app} — (title hidden)`;
  return `${app} — (no title)`;
}

function Row({
  activity,
  projects,
  name,
  onAssign,
}: {
  activity: ActivityContext;
  projects: Project[];
  name: (id: number) => string;
  onAssign: (activityId: number, projectId: number | null) => void;
}) {
  const manual = activity.basis === "manual";
  return (
    <li className="border-t border-slate-100 py-2" data-activity={activity.activityId}>
      <div className="flex flex-wrap items-baseline gap-2">
        <span className="whitespace-nowrap font-mono text-xs text-slate-500">
          {time(activity.startedAt)}–{time(activity.endedAt)}
        </span>
        <span className="text-xs text-slate-500">{duration(activity.seconds)}</span>
        <span className="min-w-0 flex-1 break-words">{windowLabel(activity)}</span>
      </div>
      <div className="mt-1 flex flex-wrap items-center gap-2 text-xs">
        <span className={`rounded px-1.5 py-0.5 ${STATUS_CLASS[activity.status]}`} data-status={activity.status}>
          {activity.status === "resolved" && activity.projectId !== null
            ? name(activity.projectId)
            : activity.status === "ambiguous"
              ? activity.projectIds.length > 0
                ? `Ambiguous: ${activity.projectIds.map(name).join(", ")}`
                : "Ambiguous"
              : "No project"}
        </span>
        {activity.basis && <span className="text-slate-500">({BASIS_LABEL[activity.basis]})</span>}
        <span className="text-slate-600">{activity.explanation}</span>
      </div>
      <div className="mt-1 flex flex-wrap items-center gap-2 text-xs">
        <label className="flex items-center gap-1 text-slate-600">
          Assign:
          <select
            className="rounded border border-slate-300 px-1 py-0.5"
            value={manual && activity.projectId !== null ? String(activity.projectId) : ""}
            onChange={(e) => onAssign(activity.activityId, e.target.value === "" ? null : Number(e.target.value))}
          >
            <option value="">{manual ? "Remove my assignment" : "By rules (no manual assignment)"}</option>
            {projects.map((p) => (
              <option key={p.id} value={p.id}>
                {p.name}
              </option>
            ))}
          </select>
        </label>
        {activity.hits.length > 0 && activity.status !== "resolved" && (
          <span className="text-slate-500">
            Names found:{" "}
            {activity.hits
              .map((h) => `${h.repository} (“${h.matched}”${h.strong ? "" : ", weak"})`)
              .join("; ")}
          </span>
        )}
      </div>
    </li>
  );
}

export function WindowContextPanel({ date, onError }: { date: string; onError: (message: string) => void }) {
  const [open, setOpen] = useState(false);
  const [day, setDay] = useState<WindowContextDay | null>(null);
  const [projects, setProjects] = useState<Project[]>([]);
  const [filter, setFilter] = useState<Filter>("unresolved");
  const [busy, setBusy] = useState(false);

  const refresh = useCallback(async () => {
    setBusy(true);
    try {
      const [context, overview] = await Promise.all([api.getWindowContext(date), api.getProjectOverview()]);
      setDay(context);
      setProjects(overview.projects);
    } catch (err) {
      onError(errorMessage(err));
    } finally {
      setBusy(false);
    }
  }, [date, onError]);

  useEffect(() => {
    if (open) void refresh();
  }, [open, refresh]);

  const assign = useCallback(
    async (activityId: number, projectId: number | null) => {
      setBusy(true);
      try {
        setDay(await api.setActivityProject(date, activityId, projectId));
      } catch (err) {
        onError(errorMessage(err));
      } finally {
        setBusy(false);
      }
    },
    [date, onError],
  );

  const name = (id: number) => projects.find((p) => p.id === id)?.name ?? `project ${id}`;
  const active = projects.filter((p) => p.archivedAt === null);
  const shown = (day?.activities ?? []).filter((a) => filter === "all" || a.status === filter);
  const count = (status: Filter) => (day?.activities ?? []).filter((a) => status === "all" || a.status === status).length;

  return (
    <details
      className="mt-6 rounded-md border border-slate-200 bg-white p-4"
      onToggle={(e) => setOpen((e.currentTarget as HTMLDetailsElement).open)}
    >
      <summary className="cursor-pointer font-semibold">Window activity by project</summary>
      <p className="mt-1 text-xs text-slate-500">
        Which project each window of {date} belongs to, read from the application name and window title only, after
        your privacy rules. A title must name an assigned repository or contain a project&apos;s title keyword; short
        or common names never decide, several matches stay ambiguous, and nothing is guessed from what came before or
        after. Your own assignment always wins. Recorded activity is never changed.
      </p>
      {day && (
        <p className="mt-2 text-sm" data-totals>
          {duration(day.resolvedSeconds)} in projects · {duration(day.ambiguousSeconds)} ambiguous ·{" "}
          {duration(day.unresolvedSeconds)} without a project
        </p>
      )}
      <div className="mt-2 flex flex-wrap items-center gap-2 text-xs">
        {(["unresolved", "ambiguous", "resolved", "all"] as const).map((f) => (
          <button
            key={f}
            type="button"
            className={`rounded border px-2 py-0.5 ${filter === f ? "border-slate-500 bg-slate-100" : "border-slate-200"}`}
            onClick={() => setFilter(f)}
          >
            {f === "all" ? "All" : f[0].toUpperCase() + f.slice(1)} ({count(f)})
          </button>
        ))}
        <button
          type="button"
          className="rounded border border-slate-200 px-2 py-0.5"
          disabled={busy}
          onClick={() => void refresh()}
        >
          Refresh
        </button>
        {busy && <span className="text-slate-500">Loading…</span>}
      </div>
      {day && shown.length === 0 && <p className="mt-2 text-xs text-slate-500">No activity here for this day.</p>}
      <ul className="mt-2">
        {shown.map((activity) => (
          <Row
            key={activity.activityId}
            activity={activity}
            projects={active}
            name={name}
            onAssign={(id, project) => void assign(id, project)}
          />
        ))}
      </ul>
    </details>
  );
}
