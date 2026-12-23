// The app (docs/proposals/phase-ui-revamp.md §2): a sidebar with the tracking control
// and pages Today, Review, Activity, Projects, Sources and Settings, plus Export. All
// data comes from Rust commands (see api.ts); day boundaries and aggregation are
// computed in the backend (ADR-0006). The selected date is shared by Today, Review and
// Activity, and an open "today" follows midnight.
import { useCallback, useEffect, useState, useSyncExternalStore } from "react";
import { api, errorMessage, type PrivacyPolicy, type TrackingSession } from "./api";
import { AppUsage } from "./components/AppUsage";
import { CategoryDayCard, CategoryRulesPanel, type RulePrefill } from "./components/CategoryRulesPanel";
import { DateNavigator, dateTitle } from "./components/DateNavigator";
import { DayReviewPanel } from "./components/DayReviewPanel";
import { ExportDialog } from "./components/ExportDialog";
import { GitHubPanel } from "./components/GitHubPanel";
import { GitLabPanel } from "./components/GitLabPanel";
import { GitPanel } from "./components/GitPanel";
import { JiraPanel } from "./components/JiraPanel";
import { LogToJiraDialog } from "./components/LogToJiraDialog";
import { Notices } from "./components/Notices";
import { ClaudeSettings } from "./components/ClaudeSettings";
import { PrivacyPanel } from "./components/PrivacyPanel";
import { ProjectsPanel } from "./components/ProjectsPanel";
import { ReviewCard } from "./components/ReviewCard";
import { AppShell, PageHeader } from "./components/shell/AppShell";
import { EmptyState, ErrorState, LoadingState } from "./components/States";
import { SummaryCards } from "./components/SummaryCards";
import { Timeline } from "./components/Timeline";
import { WindowContextPanel } from "./components/WindowContextPanel";
import { useDashboard } from "./hooks/useDashboard";
import { useReviewSummary } from "./hooks/useReviewSummary";
import { useTheme, type ThemeChoice } from "./hooks/useTheme";
import { useTracker } from "./hooks/useTracker";
import { useWindowVisible } from "./hooks/useWindowVisible";
import { addDays, todayKey } from "./lib/format";
import { DATED_PAGES, PAGES, isTyping, useNavigation, type Page } from "./lib/navigation";
import { Card, CardBody, CardHeader, SegmentedControl, TabPanel, Tabs, useToast } from "./ui";
import { Info } from "lucide-react";
import { getVersion } from "@tauri-apps/api/app";

/**
 * The local calendar date, checked every 30 s while the window is visible. Every render
 * reads it, so the render that shows the window again already has the new date after
 * midnight, and the pages load once, for that date.
 */
function useToday(): string {
  const visible = useWindowVisible();
  const subscribe = useCallback(
    (check: () => void) => {
      if (!visible) return () => {};
      const timer = window.setInterval(check, 30_000);
      return () => window.clearInterval(timer);
    },
    [visible],
  );
  return useSyncExternalStore(subscribe, todayKey);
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
  // Null until the app has answered, and if it cannot.
  const [version, setVersion] = useState<string | null>(null);
  const [exportOpen, setExportOpen] = useState(false);
  // The date Log to Jira was opened for, or null. It stays when midnight passes, so a draft
  // left open while the window is hidden keeps its day.
  const [logToJiraDate, setLogToJiraDate] = useState<string | null>(null);
  // Goes up when Log to Jira closes, so Review shows what was logged.
  const [loggedVersion, setLoggedVersion] = useState(0);
  const closeLogToJira = () => {
    setLogToJiraDate(null);
    setLoggedVersion((n) => n + 1);
  };
  const [projectsTab, setProjectsTab] = useState<"projects" | "categories">("projects");
  const [sourcesTab, setSourcesTab] = useState<"git" | "github" | "gitlab" | "jira">("git");
  const [rulePrefill, setRulePrefill] = useState<RulePrefill | null>(null);

  const { status, running, busy, toggle } = useTracker(setError);

  const today = useToday();
  // Null follows today, so an open "today" moves on at midnight.
  const [pickedDate, setPickedDate] = useState<string | null>(null);
  const date = pickedDate ?? today;
  const isToday = date === today;
  const setDate = useCallback((next: string) => setPickedDate(next === todayKey() ? null : next), []);

  // Reload when tracking starts/stops, the open segment changes, or privacy changes.
  const refreshKey = `${status.session?.id ?? "-"}|${status.current?.startedAt ?? "-"}|${privacyVersion}`;
  const dashboard = useDashboard(date, isToday, refreshKey);
  // Also reloaded on entering and leaving Review, so the card and badge follow your decisions.
  const review = useReviewSummary(date, `${refreshKey}|${page === "review"}`);

  useEffect(() => {
    const report = (e: unknown) => setError(errorMessage(e));
    api.takeRecoveredSessions().then(setRecovered).catch(report);
    api.getPrivacySettings().then(setPrivacy).catch(report);
    getVersion().then(setVersion).catch(report);
  }, []);

  // Tracking starts and stops only on this explicit action.
  const toggleTracking = useCallback(async () => {
    setError(null);
    await toggle();
  }, [toggle]);

  const toast = useToast();
  const updatePrivacy = useCallback(
    async (change: () => Promise<PrivacyPolicy>) => {
      try {
        setPrivacy(await change());
        setPrivacyVersion((v) => v + 1);
      } catch (e) {
        toast.error("The privacy change was not saved", errorMessage(e));
      }
    },
    [toast],
  );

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
  }, [navigate, page, date, today, setDate]);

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
        <DayReviewPanel
          date={date}
          refreshKey={`${refreshKey}|${loggedVersion}`}
          onError={setError}
          onExport={() => setExportOpen(true)}
          onLogToJira={() => setLogToJiraDate(date)}
        />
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
            { value: "jira", label: "Jira" },
          ]}
        >
          <TabPanel value="git">
            <GitPanel onError={setError} />
          </TabPanel>
          <TabPanel value="github">
            <GitHubPanel onError={setError} />
          </TabPanel>
          <TabPanel value="gitlab">
            <GitLabPanel onError={setError} />
          </TabPanel>
          <TabPanel value="jira">
            <JiraPanel onError={setError} />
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
          {privacy && <PrivacyPanel policy={privacy} onChange={updatePrivacy} />}
          <ClaudeSettings />
          <Card>
            <CardHeader icon={<Info size={18} />} title="About" description={version ? `Worklog Assistant ${version}` : "Worklog Assistant"} />
            <CardBody className="max-w-3xl space-y-2 text-sm text-muted">
              <p>
                Your activity stays on this computer, in a local database. Nothing is sent anywhere on its own: GitHub
                and GitLab are contacted only when you connect them, list or check them, or press Sync now, and only for
                the repositories and projects you choose. Jira is contacted only when you connect it, check access,
                show your tickets, use Log to Jira, or check or remove a worklog. The only things the app changes there
                are to add the worklogs you confirm and to remove one of those when you ask. Claude Code is asked for its version and
                login on this page and in Log to Jira. Work data goes to Anthropic only when you press Draft with Claude
                there, and you can see exactly what is sent first. Local Git is read with read-only commands and never
                uses the network.
              </p>
              <p>
                Closing or minimizing the window does not end the app: it keeps running, and recording if tracking is
                on, behind its icon near the clock. Choose Quit in the icon's menu to end it.
              </p>
              <p>
                Nothing is approved without you, and idle time is shown, never judged. Exports are written only where you
                save them.
              </p>
            </CardBody>
          </Card>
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
      {/* Mounted only while open: closing it forgets the draft. */}
      {logToJiraDate && (
        <LogToJiraDialog
          date={logToJiraDate}
          today={today}
          onClose={closeLogToJira}
          onGoToSources={() => {
            closeLogToJira();
            setSourcesTab("jira");
            navigate("sources");
          }}
          onGoToSettings={() => {
            closeLogToJira();
            navigate("settings");
          }}
        />
      )}
    </AppShell>
  );
}
