// Minimal Phase 1 validation UI: start/stop, current activity, session timeline,
// privacy settings. Not the Phase 2 dashboard.
import { useCallback, useEffect, useState } from "react";
import {
  api,
  errorMessage,
  events,
  type Activity,
  type IdlePeriod,
  type MatchKind,
  type PrivacyAction,
  type PrivacyPolicy,
  type SessionTimeline,
  type TrackerStatus,
  type TrackingSession,
} from "./api";

const time = (iso: string) => new Date(iso).toLocaleTimeString();
const dateTime = (iso: string) => new Date(iso).toLocaleString();

function duration(from: string, to: string): string {
  const seconds = Math.max(0, Math.round((Date.parse(to) - Date.parse(from)) / 1000));
  const h = Math.floor(seconds / 3600);
  const m = Math.floor((seconds % 3600) / 60);
  const s = seconds % 60;
  return h > 0 ? `${h}h ${m}m` : m > 0 ? `${m}m ${s}s` : `${s}s`;
}

function activityLabel(a: { processName: string | null; titleState: string }): string {
  if (a.titleState === "excluded") return "Excluded app";
  return a.processName ?? "Unknown app";
}

function titleLabel(a: { windowTitle: string | null; titleState: string }): string {
  switch (a.titleState) {
    case "full":
      return a.windowTitle ?? "";
    case "redacted":
      return "(title redacted)";
    case "excluded":
      return "(excluded by privacy rule)";
    default:
      return "(no title)";
  }
}

type Row =
  | { type: "activity"; startedAt: string; endedAt: string; item: Activity }
  | { type: "idle"; startedAt: string; endedAt: string; item: IdlePeriod };

function timelineRows(timeline: SessionTimeline): Row[] {
  const rows: Row[] = [
    ...timeline.activities.map((a) => ({ type: "activity" as const, startedAt: a.startedAt, endedAt: a.endedAt, item: a })),
    ...timeline.idlePeriods.map((i) => ({ type: "idle" as const, startedAt: i.startedAt, endedAt: i.endedAt, item: i })),
  ];
  return rows.sort((x, y) => Date.parse(x.startedAt) - Date.parse(y.startedAt));
}

export default function App() {
  const [status, setStatus] = useState<TrackerStatus>({ session: null, current: null });
  const [sessions, setSessions] = useState<TrackingSession[]>([]);
  const [selectedId, setSelectedId] = useState<number | null>(null);
  const [timeline, setTimeline] = useState<SessionTimeline | null>(null);
  const [privacy, setPrivacy] = useState<PrivacyPolicy | null>(null);
  const [recovered, setRecovered] = useState<TrackingSession[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const running = status.session !== null;

  const refreshSessions = useCallback(async () => {
    const list = await api.listSessions(20);
    setSessions(list);
    setSelectedId((current) => current ?? list[0]?.id ?? null);
  }, []);

  const refreshTimeline = useCallback(async (id: number | null) => {
    setTimeline(id === null ? null : await api.getSessionTimeline(id));
  }, []);

  // Initial load and event subscriptions.
  useEffect(() => {
    const report = (e: unknown) => setError(errorMessage(e));
    api.getStatus().then(setStatus).catch(report);
    api.takeRecoveredSessions().then(setRecovered).catch(report);
    api.getPrivacySettings().then(setPrivacy).catch(report);
    refreshSessions().catch(report);

    const subscriptions = [
      events.onActivityChanged(setStatus),
      events.onSessionLost(() => setError("The tracking session was closed by another instance.")),
      events.onError(setError),
    ];
    return () => {
      subscriptions.forEach((p) => p.then((unlisten) => unlisten()));
    };
  }, [refreshSessions]);

  // Keep the timeline fresh: on every status change, and every 10 s while running.
  useEffect(() => {
    refreshTimeline(selectedId).catch((e) => setError(errorMessage(e)));
    if (!running) return;
    const timer = window.setInterval(() => {
      refreshTimeline(selectedId).catch((e) => setError(errorMessage(e)));
    }, 10_000);
    return () => window.clearInterval(timer);
  }, [selectedId, status, running, refreshTimeline]);

  async function toggleTracking() {
    setBusy(true);
    setError(null);
    try {
      if (running) {
        await api.stopTracking();
      } else {
        const session = await api.startTracking();
        setSelectedId(session.id);
      }
      setStatus(await api.getStatus());
      await refreshSessions();
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  }

  async function updatePrivacy(change: () => Promise<PrivacyPolicy>) {
    try {
      setPrivacy(await change());
      await refreshTimeline(selectedId);
    } catch (e) {
      setError(errorMessage(e));
    }
  }

  return (
    <main className="min-h-screen bg-slate-50 p-6 text-sm text-slate-900">
      <header className="flex items-center justify-between">
        <div>
          <h1 className="text-xl font-semibold">Worklog Assistant</h1>
          <p className="text-slate-500">
            {running ? `Tracking since ${time(status.session!.startedAt)}` : "Not tracking"}
          </p>
        </div>
        <button
          type="button"
          onClick={toggleTracking}
          disabled={busy}
          className={`rounded-md px-4 py-2 font-medium text-white disabled:opacity-50 ${
            running ? "bg-rose-600 hover:bg-rose-700" : "bg-emerald-600 hover:bg-emerald-700"
          }`}
        >
          {running ? "Stop tracking" : "Start tracking"}
        </button>
      </header>

      {recovered.length > 0 && (
        <div className="mt-4 rounded-md border border-amber-300 bg-amber-50 p-3 text-amber-900">
          {recovered.length === 1 ? "A session was" : `${recovered.length} sessions were`} interrupted
          when the app last closed unexpectedly. Tracking was not resumed.
          <button type="button" className="ml-2 underline" onClick={() => setRecovered([])}>
            Dismiss
          </button>
        </div>
      )}

      {error && (
        <div className="mt-4 rounded-md border border-rose-300 bg-rose-50 p-3 text-rose-900">
          {error}
          <button type="button" className="ml-2 underline" onClick={() => setError(null)}>
            Dismiss
          </button>
        </div>
      )}

      <section className="mt-6 rounded-md border border-slate-200 bg-white p-4">
        <h2 className="font-semibold">Current</h2>
        {!status.current ? (
          <p className="mt-1 text-slate-500">{running ? "Waiting for the first observation…" : "—"}</p>
        ) : status.current.kind === "activity" ? (
          <p className="mt-1">
            <span className="font-medium">{activityLabel(status.current.details)}</span>{" "}
            <span className="text-slate-600">{titleLabel(status.current.details)}</span>{" "}
            <span className="text-slate-400">since {time(status.current.startedAt)}</span>
          </p>
        ) : (
          <p className="mt-1 text-slate-600">
            Idle ({status.current.reason === "locked" ? "workstation locked" : "no input"}) since{" "}
            {time(status.current.startedAt)}
          </p>
        )}
      </section>

      <div className="mt-6 grid grid-cols-[14rem_1fr] gap-4">
        <section className="rounded-md border border-slate-200 bg-white p-2">
          <h2 className="px-2 py-1 font-semibold">Sessions</h2>
          <ul>
            {sessions.map((s) => (
              <li key={s.id}>
                <button
                  type="button"
                  onClick={() => setSelectedId(s.id)}
                  className={`w-full rounded px-2 py-1 text-left hover:bg-slate-100 ${
                    s.id === selectedId ? "bg-slate-100" : ""
                  }`}
                >
                  <div>{dateTime(s.startedAt)}</div>
                  <div className="text-xs text-slate-500">{s.status}</div>
                </button>
              </li>
            ))}
            {sessions.length === 0 && <li className="px-2 text-slate-500">No sessions yet.</li>}
          </ul>
        </section>

        <section className="rounded-md border border-slate-200 bg-white p-2">
          <h2 className="px-2 py-1 font-semibold">Timeline</h2>
          {!timeline ? (
            <p className="px-2 text-slate-500">Select a session.</p>
          ) : (
            <table className="w-full">
              <thead className="text-left text-xs text-slate-500">
                <tr>
                  <th className="px-2 py-1">Time</th>
                  <th className="px-2 py-1">Duration</th>
                  <th className="px-2 py-1">Activity</th>
                </tr>
              </thead>
              <tbody>
                {timelineRows(timeline).map((row) => (
                  <tr key={`${row.type}-${row.item.id}`} className="border-t border-slate-100 align-top">
                    <td className="whitespace-nowrap px-2 py-1">
                      {time(row.startedAt)}–{time(row.endedAt)}
                    </td>
                    <td className="whitespace-nowrap px-2 py-1">{duration(row.startedAt, row.endedAt)}</td>
                    <td className="px-2 py-1">
                      {row.type === "activity" ? (
                        <>
                          <span className="font-medium">{activityLabel(row.item)}</span>{" "}
                          <span className="text-slate-600">{titleLabel(row.item)}</span>
                        </>
                      ) : (
                        <span className="text-slate-500">
                          Idle — {row.item.reason === "locked" ? "workstation locked" : "no input"}
                        </span>
                      )}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
        </section>
      </div>

      {privacy && <PrivacyPanel policy={privacy} onChange={updatePrivacy} />}
    </main>
  );
}

function PrivacyPanel({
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
    <section className="mt-6 rounded-md border border-slate-200 bg-white p-4">
      <h2 className="font-semibold">Privacy</h2>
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
            <span className="text-slate-500">
              ({rule.matchKind.replace("_", " ")} → {rule.action === "exclude" ? "exclude" : "redact title"})
            </span>
            <button
              type="button"
              className="ml-auto text-rose-600 hover:underline"
              onClick={() => onChange(() => api.deletePrivacyRule(rule.id!))}
            >
              Remove
            </button>
          </li>
        ))}
        {policy.rules.length === 0 && <li className="text-slate-500">No privacy rules.</li>}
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
          className="rounded border border-slate-300 px-2 py-1"
          value={matchKind}
          onChange={(e) => setMatchKind(e.target.value as MatchKind)}
        >
          <option value="process_name">Process name</option>
          <option value="executable_path">Executable path</option>
          <option value="title_contains">Title contains</option>
        </select>
        <input
          className="min-w-48 flex-1 rounded border border-slate-300 px-2 py-1"
          placeholder="e.g. KeePass.exe"
          value={pattern}
          onChange={(e) => setPattern(e.target.value)}
        />
        <select
          className="rounded border border-slate-300 px-2 py-1"
          value={action}
          onChange={(e) => setAction(e.target.value as PrivacyAction)}
        >
          <option value="exclude">Exclude</option>
          <option value="redact_title">Redact title</option>
        </select>
        <button type="submit" className="rounded-md bg-slate-800 px-3 py-1 text-white hover:bg-slate-900">
          Add rule
        </button>
      </form>
    </section>
  );
}
