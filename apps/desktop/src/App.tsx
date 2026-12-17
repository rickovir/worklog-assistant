// The app (docs/proposals/phase-ui-revamp.md §2): a sidebar with the tracking control
// and pages Today, Review, Activity, Projects, Sources and Settings, plus Export. All
// data comes from Rust commands (see api.ts); day boundaries and aggregation are
// computed in the backend (ADR-0006). The selected date is shared by Today, Review and
// Activity, and an open "today" follows midnight.
import { useCallback, useEffect, useRef, useState } from "react";
import { api, errorMessage, type PrivacyPolicy, type TrackingSession } from "./api";
import { AppUsage } from "./components/AppUsage";
import { CategoryDayCard, CategoryRulesPanel, type RulePrefill } from "./components/CategoryRulesPanel";
import { DateNavigator, dateTitle } from "./components/DateNavigator";
import { DayReviewPanel } from "./components/DayReviewPanel";
import { ExportDialog } from "./components/ExportDialog";
import { GitHubPanel } from "./components/GitHubPanel";
import { GitLabPanel } from "./components/GitLabPanel";
import { GitPanel } from "./components/GitPanel";
import { Notices } from "./components/Notices";
import { PrivacyPanel } from "./components/PrivacyPanel";
import { ProjectsPanel } from "./components/ProjectsPanel";
import { ReviewCard } from "./components/ReviewCard";
import { AppShell, PageHeader } from "./components/shell/AppShell";
import { PanelHost } from "./components/shell/PanelHost";
import { EmptyState, ErrorState, LoadingState } from "./components/States";
import { SummaryCards } from "./components/SummaryCards";
import { Timeline } from "./components/Timeline";
import { WindowContextPanel } from "./components/WindowContextPanel";
import { useDashboard } from "./hooks/useDashboard";
import { useReviewSummary } from "./hooks/useReviewSummary";
import { useTheme, type ThemeChoice } from "./hooks/useTheme";
import { useTracker } from "./hooks/useTracker";
import { addDays, todayKey } from "./lib/format";
import { DATED_PAGES, PAGES, isTyping, useNavigation, type Page } from "./lib/navigation";
import { Card, CardBody, CardHeader, SegmentedControl, TabPanel, Tabs } from "./ui";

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

const PAGE_TITLE: Record<Exclude<Page, "today" | "review" | "activity">, string> = {
  projects: "Projects",
  sources: "Sources",
  settings: "Settings",
};

export default function App() {
  const theme = useTheme();
  const { page, navigate } = useNavigation();
  const [error, setError] = useState<string | null>(null);
  const [recovered, setRecovered] = useState<TrackingSession[]>([]);
  const [privacy, setPrivacy] = useState<PrivacyPolicy | null>(null);
  const [privacyVersion, setPrivacyVersion] = useState(0);
  const [exportOpen, setExportOpen] = useState(false);
  const [projectsTab, setProjectsTab] = useState<"projects" | "categories">("projects");
  const [sourcesTab, setSourcesTab] = useState<"git" | "github" | "gitlab">("git");
  const [rulePrefill, setRulePrefill] = useState<RulePrefill | null>(null);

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
  // Also reloaded on entering and leaving Review, so the card and badge follow your decisions.
  const review = useReviewSummary(date, `${refreshKey}|${page === "review"}`);

  useEffect(() => {
    const report = (e: unknown) => setError(errorMessage(e));
    api.takeRecoveredSessions().then(setRecovered).catch(report);
    api.getPrivacySettings().then(setPrivacy).catch(report);
  }, []);

  // Tracking starts and stops only on this explicit action.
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

  // Keyboard: Ctrl+1…6 pages; on dated pages Alt+←/→ previous/next day and T today.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.ctrlKey && !e.altKey && !e.shiftKey && /^[1-6]$/.test(e.key)) {
        e.preventDefault();
        navigate(PAGES[Number(e.key) - 1]);
        return;
      }
      if (!DATED_PAGES.has(page) || isTyping(e.target)) return;
      if (e.altKey && !e.ctrlKey && (e.key === "ArrowLeft" || e.key === "ArrowRight")) {
        e.preventDefault();
        const next = addDays(date, e.key === "ArrowLeft" ? -1 : 1);
        if (next <= today) setDate(next);
      } else if (!e.ctrlKey && !e.altKey && !e.metaKey && (e.key === "t" || e.key === "T")) {
        setDate(today);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [navigate, page, date, today]);

  const { data } = dashboard;
  let todayBody;
  if (data) {
    todayBody =
      data.summary.sessionCount === 0 ? (
        <EmptyState isToday={isToday} running={running} busy={busy} onStart={toggleTracking} />
      ) : (
        <>
          <div className="grid grid-cols-1 gap-4 lg:grid-cols-[minmax(0,2fr)_minmax(18rem,1fr)]">
            <SummaryCards summary={data.summary} />
            <ReviewCard
              summary={review.summary}
              error={review.error}
              onRetry={review.reload}
              onOpen={() => navigate("review")}
            />
          </div>
          {/* minmax(0, …) tracks: a column's minimum must not be its content's min-content width,
              or long unwrapped titles widen the page. */}
          <div className="mt-4 grid grid-cols-1 gap-4 lg:grid-cols-[minmax(16rem,2fr)_minmax(0,3fr)]">
            <AppUsage apps={data.apps} />
            <Timeline sessions={data.sessions} />
          </div>
        </>
      );
  } else if (dashboard.error) {
    todayBody = <ErrorState message={dashboard.error} onRetry={dashboard.reload} />;
  } else {
    todayBody = <LoadingState />;
  }

  let header;
  if (DATED_PAGES.has(page)) {
    const { title, subtitle } = dateTitle(date, today);
    const prefix = page === "review" ? "Review · " : page === "activity" ? "Activity · " : "";
    header = (
      <PageHeader title={`${prefix}${title}`} subtitle={subtitle}>
        <DateNavigator date={date} today={today} loading={dashboard.loading && data !== null} onChange={setDate} />
      </PageHeader>
    );
  } else {
    header = <PageHeader title={PAGE_TITLE[page as keyof typeof PAGE_TITLE]} />;
  }

  let content;
  switch (page) {
    case "today":
      content = (
        <>
          {data && dashboard.error && (
            <p className="mb-2 text-xs text-danger-text">
              Showing the last loaded data; refreshing failed: {dashboard.error}
            </p>
          )}
          {todayBody}
        </>
      );
      break;
    case "review":
      content = (
        <DayReviewPanel date={date} refreshKey={refreshKey} onError={setError} onExport={() => setExportOpen(true)} />
      );
      break;
    case "activity":
      content = (
        <div className="space-y-6">
          <WindowContextPanel date={date} onError={setError} />
          <CategoryDayCard
            date={date}
            onError={setError}
            onCreateRule={(kind, pattern) => {
              setRulePrefill({ kind, pattern, nonce: Date.now() });
              setProjectsTab("categories");
              navigate("projects");
            }}
          />
        </div>
      );
      break;
    case "projects":
      content = (
        <Tabs
          label="Projects"
          value={projectsTab}
          onChange={setProjectsTab}
          tabs={[
            { value: "projects", label: "Projects" },
            { value: "categories", label: "Categories" },
          ]}
        >
          <TabPanel value="projects">
            <ProjectsPanel onError={setError} />
          </TabPanel>
          <TabPanel value="categories">
            <CategoryRulesPanel date={date} onError={setError} prefill={rulePrefill} />
          </TabPanel>
        </Tabs>
      );
      break;
    case "sources":
      content = (
        <Tabs
          label="Sources"
          value={sourcesTab}
          onChange={setSourcesTab}
          tabs={[
            { value: "git", label: "Local Git" },
            { value: "github", label: "GitHub" },
            { value: "gitlab", label: "GitLab Self-Managed" },
          ]}
        >
          <TabPanel value="git">
            <PanelHost>
              <GitPanel onError={setError} />
            </PanelHost>
          </TabPanel>
          <TabPanel value="github">
            <PanelHost>
              <GitHubPanel onError={setError} />
            </PanelHost>
          </TabPanel>
          <TabPanel value="gitlab">
            <PanelHost>
              <GitLabPanel onError={setError} />
            </PanelHost>
          </TabPanel>
        </Tabs>
      );
      break;
    case "settings":
      content = (
        <div className="space-y-4">
          <Card>
            <CardHeader title="Appearance" description="Stored on this computer only, not in your worklog." />
            <CardBody>
              <SegmentedControl<ThemeChoice>
                label="Theme"
                value={theme.choice}
                onChange={theme.setChoice}
                options={[
                  { value: "system", label: "System" },
                  { value: "light", label: "Light" },
                  { value: "dark", label: "Dark" },
                ]}
              />
            </CardBody>
          </Card>
          <section aria-labelledby="privacy-heading">
            <h2 id="privacy-heading" className="mb-2 text-md font-semibold">
              Privacy
            </h2>
            {privacy && (
              <PanelHost>
                <PrivacyPanel policy={privacy} onChange={updatePrivacy} />
              </PanelHost>
            )}
          </section>
        </div>
      );
      break;
  }

  return (
    <AppShell
      page={page}
      onNavigate={navigate}
      onExport={() => setExportOpen(true)}
      status={status}
      trackerBusy={busy}
      onToggleTracking={toggleTracking}
      reviewBadge={review.summary?.pending}
    >
      {header}
      <Notices
        recovered={page === "today" ? recovered : []}
        error={error}
        onDismissRecovered={() => setRecovered([])}
        onDismissError={() => setError(null)}
      />
      {content}
      <ExportDialog
        open={exportOpen}
        onOpenChange={setExportOpen}
        date={date}
        today={today}
        running={running}
        privacy={privacy}
        onGoToReview={() => navigate("review")}
      />
    </AppShell>
  );
}
