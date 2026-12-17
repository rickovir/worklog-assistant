// Phase 2 dashboard: tracker controls, date navigation, daily summary, time per
// application and session timelines, and the day review (ADR-0018). All data comes from Rust commands (see api.ts);
// day boundaries and aggregation are computed in the backend (ADR-0006).
import { useCallback, useEffect, useRef, useState } from "react";
import { api, errorMessage, type PrivacyPolicy, type TrackingSession } from "./api";
import { AppUsage } from "./components/AppUsage";
import { DateNavigator } from "./components/DateNavigator";
import { DayReviewPanel } from "./components/DayReviewPanel";
import { Distribution } from "./components/Distribution";
import { ExportPanel } from "./components/ExportPanel";
import { GitHubPanel } from "./components/GitHubPanel";
import { GitLabPanel } from "./components/GitLabPanel";
import { GitPanel } from "./components/GitPanel";
import { Header } from "./components/Header";
import { Notices } from "./components/Notices";
import { PrivacyPanel } from "./components/PrivacyPanel";
import { ProjectsPanel } from "./components/ProjectsPanel";
import { WindowContextPanel } from "./components/WindowContextPanel";
import { CategoryRulesPanel } from "./components/CategoryRulesPanel";
import { EmptyState, ErrorState, LoadingState } from "./components/States";
import { SummaryCards } from "./components/SummaryCards";
import { Timeline } from "./components/Timeline";
import { useDashboard } from "./hooks/useDashboard";
import { useTracker } from "./hooks/useTracker";
import { useTheme } from "./hooks/useTheme";
import { todayKey } from "./lib/format";

/** Follows the local calendar date; an open "today" view moves on at midnight. */
function useToday(onRollover: (previous: string, next: string) => void) {
  const [today, setToday] = useState(todayKey);
  const previous = useRef(today);
  useEffect(() => {
    const timer = window.setInterval(() => setToday(todayKey()), 30_000);
    return () => window.clearInterval(timer);
  }, []);
  useEffect(() => {
    if (previous.current !== today) onRollover(previous.current, today);
    previous.current = today;
  }, [today, onRollover]);
  return today;
}

export default function App() {
  useTheme(); // follows the Windows theme (Settings override comes in U8)
  const [error, setError] = useState<string | null>(null);
  const [recovered, setRecovered] = useState<TrackingSession[]>([]);
  const [privacy, setPrivacy] = useState<PrivacyPolicy | null>(null);
  const [privacyVersion, setPrivacyVersion] = useState(0);
  const [exportOpen, setExportOpen] = useState(false);

  const { status, running, busy, toggle } = useTracker(setError);

  const [date, setDate] = useState(todayKey);
  const followToday = useCallback(
    (previous: string, next: string) => setDate((d) => (d === previous ? next : d)),
    [],
  );
  const today = useToday(followToday);
  const isToday = date === today;

  // Reload when tracking starts/stops, the open segment changes, or privacy changes.
  const refreshKey = `${status.session?.id ?? "-"}|${status.current?.startedAt ?? "-"}|${privacyVersion}`;
  const dashboard = useDashboard(date, isToday, refreshKey);

  useEffect(() => {
    const report = (e: unknown) => setError(errorMessage(e));
    api.takeRecoveredSessions().then(setRecovered).catch(report);
    api.getPrivacySettings().then(setPrivacy).catch(report);
  }, []);

  const toggleTracking = useCallback(async () => {
    setError(null);
    await toggle();
  }, [toggle]);

  const updatePrivacy = useCallback(async (change: () => Promise<PrivacyPolicy>) => {
    try {
      setPrivacy(await change());
      setPrivacyVersion((v) => v + 1);
    } catch (e) {
      setError(errorMessage(e));
    }
  }, []);

  const { data } = dashboard;
  let body;
  if (data) {
    body =
      data.summary.sessionCount === 0 ? (
        <EmptyState isToday={isToday} running={running} />
      ) : (
        <>
          <SummaryCards summary={data.summary} />
          <Distribution summary={data.summary} />
          {/* minmax(0, …) tracks: a column's minimum must not be its content's min-content width,
              or long unwrapped titles widen the page. */}
          <div className="mt-4 grid grid-cols-1 gap-4 lg:grid-cols-[minmax(16rem,2fr)_minmax(0,3fr)]">
            <AppUsage apps={data.apps} />
            <Timeline sessions={data.sessions} />
          </div>
        </>
      );
  } else if (dashboard.error) {
    body = <ErrorState message={dashboard.error} onRetry={dashboard.reload} />;
  } else {
    body = <LoadingState />;
  }

  return (
    <main className="min-h-screen bg-canvas p-6 text-sm text-fg">
      <Header status={status} busy={busy} onToggle={toggleTracking} />
      <Notices
        recovered={recovered}
        error={error}
        onDismissRecovered={() => setRecovered([])}
        onDismissError={() => setError(null)}
      />
      <DateNavigator
        date={date}
        today={today}
        loading={dashboard.loading && data !== null}
        onChange={setDate}
        onExport={() => setExportOpen((open) => !open)}
      />
      {exportOpen && (
        <ExportPanel
          date={date}
          today={today}
          running={running}
          privacy={privacy}
          onClose={() => setExportOpen(false)}
        />
      )}
      {data && dashboard.error && (
        <p className="mt-2 text-xs text-danger-text">
          Showing the last loaded data; refreshing failed: {dashboard.error}
        </p>
      )}
      {body}
      <DayReviewPanel date={date} refreshKey={refreshKey} onError={setError} />
      {privacy && <PrivacyPanel policy={privacy} onChange={updatePrivacy} />}
      <GitPanel onError={setError} />
      <GitHubPanel onError={setError} />
      <GitLabPanel onError={setError} />
      <ProjectsPanel onError={setError} />
      <WindowContextPanel date={date} onError={setError} />
      <CategoryRulesPanel date={date} onError={setError} />
    </main>
  );
}
