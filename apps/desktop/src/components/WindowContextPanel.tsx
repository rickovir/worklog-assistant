// Window context (ADR-0017; UI Stage U7): which project each foreground window of the
// selected day points at, read from the application name and window title only (after
// your privacy rules), and why when it could not be decided. Nothing is guessed from
// timing, and ambiguous matches are never decided for you. Assigning an activity by hand
// wins over every rule; it never changes the recorded activity.
import { useCallback, useEffect, useMemo, useState } from "react";
import { Collapsible } from "radix-ui";
import { ChevronRight, Info, RefreshCw } from "lucide-react";
import { api, errorMessage, type ActivityContext, type Project, type WindowContextDay } from "../api";
import { formatDuration, formatTime } from "../lib/format";
import {
  Badge,
  Button,
  Card,
  CardHeader,
  EmptyState,
  NativeSelect,
  Skeleton,
  Spinner,
  Stat,
  Tooltip,
  cx,
  useToast,
} from "../ui";

const BASIS_LABEL = {
  manual: "Assigned by you",
  repository: "Repository in title",
  folderAlias: "Folder alias",
  titleKeyword: "Title keyword",
} as const;

const EXPLAINER =
  "Read from the application name and window title only, after your privacy rules. A title must name an assigned " +
  "repository or contain a project's title keyword; short or common names never decide, several matches stay " +
  "ambiguous, and nothing is guessed from what came before or after. Your own assignment always wins. Recorded " +
  "activity is never changed.";

function seconds(s: number): string {
  return formatDuration(s * 1000);
}

function windowLabel(activity: ActivityContext): { app: string; title: string | null } {
  if (activity.titleState === "excluded") return { app: "Excluded application", title: null };
  const app = activity.processName ?? "Unknown application";
  if (activity.windowTitle) return { app, title: activity.windowTitle };
  return { app, title: activity.titleState === "redacted" ? "(title hidden)" : "(no title)" };
}

interface Group {
  key: string;
  label: string;
  tone: "project" | "ambiguous" | "none";
  seconds: number;
  activities: ActivityContext[];
}

function groupsOf(day: WindowContextDay, name: (id: number) => string): Group[] {
  const map = new Map<string, Group>();
  for (const a of day.activities) {
    const [key, label, tone] =
      a.status === "resolved" && a.projectId !== null
        ? [`p${a.projectId}`, name(a.projectId), "project" as const]
        : a.status === "ambiguous"
          ? ["ambiguous", "Ambiguous", "ambiguous" as const]
          : ["none", "No project", "none" as const];
    const g = map.get(key) ?? { key, label, tone, seconds: 0, activities: [] };
    g.seconds += a.seconds;
    g.activities.push(a);
    map.set(key, g);
  }
  const order = { project: 0, ambiguous: 1, none: 2 };
  return [...map.values()].sort((p, q) => order[p.tone] - order[q.tone] || q.seconds - p.seconds);
}

function ActivityRow({
  activity,
  projects,
  name,
  busy,
  onAssign,
}: {
  activity: ActivityContext;
  projects: Project[];
  name: (id: number) => string;
  busy: boolean;
  onAssign: (activityId: number, projectId: number | null) => void;
}) {
  const manual = activity.basis === "manual";
  const { app, title } = windowLabel(activity);
  return (
    <li className="grid gap-x-4 gap-y-1 px-4 py-3 sm:grid-cols-[7.5rem_minmax(0,1fr)_auto]" data-activity={activity.activityId}>
      <div className="text-sm tabular-nums">
        <span className="text-fg">
          {formatTime(activity.startedAt)}–{formatTime(activity.endedAt)}
        </span>
        <span className="block text-xs text-muted">{seconds(activity.seconds)}</span>
      </div>
      <div className="min-w-0">
        <p className="truncate text-sm" title={title ? `${app} — ${title}` : app}>
          <span className="font-medium text-fg">{app}</span>
          {title && <span className="text-muted"> — {title}</span>}
        </p>
        <div className="mt-1 flex flex-wrap items-center gap-x-2 gap-y-1 text-xs text-muted">
          <span data-status={activity.status} className="sr-only">
            {activity.status}
          </span>
          {activity.status === "ambiguous" && activity.projectIds.length > 0 && (
            <Badge tone="warn">{activity.projectIds.map(name).join(" or ")}</Badge>
          )}
          {activity.basis && <Badge tone={manual ? "accent" : "neutral"}>{BASIS_LABEL[activity.basis]}</Badge>}
          <span>{activity.explanation}</span>
        </div>
        {activity.hits.length > 0 && activity.status !== "resolved" && (
          <p className="mt-1 text-xs text-muted">
            Names found:{" "}
            {activity.hits.map((h) => `${h.repository} (“${h.matched}”${h.strong ? "" : ", weak"})`).join("; ")}
          </p>
        )}
      </div>
      <NativeSelect
        size="sm"
        className="w-full sm:w-52!"
        aria-label="Assign to a project"
        disabled={busy}
        value={manual && activity.projectId !== null ? String(activity.projectId) : ""}
        onChange={(e) => onAssign(activity.activityId, e.target.value === "" ? null : Number(e.target.value))}
      >
        <option value="">{manual ? "Remove my assignment" : "By rules (not assigned)"}</option>
        {projects.map((p) => (
          <option key={p.id} value={p.id}>
            {p.name}
          </option>
        ))}
      </NativeSelect>
    </li>
  );
}

export function WindowContextPanel({ date, onError }: { date: string; onError: (message: string) => void }) {
  const toast = useToast();
  const [day, setDay] = useState<WindowContextDay | null>(null);
  const [projects, setProjects] = useState<Project[]>([]);
  const [busy, setBusy] = useState(false);
  const [open, setOpen] = useState<Set<string>>(new Set(["none", "ambiguous"]));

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
    void refresh();
  }, [refresh]);

  const assign = useCallback(
    async (activityId: number, projectId: number | null) => {
      setBusy(true);
      try {
        setDay(await api.setActivityProject(date, activityId, projectId));
        toast.success(projectId === null ? "Assignment removed" : "Window assigned to the project");
      } catch (err) {
        toast.error("The assignment was not saved", errorMessage(err));
      } finally {
        setBusy(false);
      }
    },
    [date, toast],
  );

  const name = useCallback((id: number) => projects.find((p) => p.id === id)?.name ?? `project ${id}`, [projects]);
  const active = projects.filter((p) => p.archivedAt === null);
  const current = day?.date === date ? day : null;
  const groups = useMemo(() => (current ? groupsOf(current, name) : []), [current, name]);
  const total = groups.reduce((s, g) => s + g.seconds, 0);

  return (
    <Card>
      <CardHeader
        title="Window activity by project"
        description={
          <span className="inline-flex items-center gap-1.5">
            Which project each window belongs to, from its application and title.
            <Tooltip content={EXPLAINER}>
              <button type="button" aria-label="How windows are matched" className="text-muted hover:text-fg">
                <Info size={14} aria-hidden />
              </button>
            </Tooltip>
          </span>
        }
        actions={
          <>
            {busy && <Spinner label="Loading…" />}
            <Button size="sm" icon={<RefreshCw size={14} />} disabled={busy} onClick={() => void refresh()}>
              Refresh
            </Button>
          </>
        }
      />
      {!current ? (
        <div className="space-y-3 p-5" aria-busy="true" aria-label="Loading">
          <Skeleton className="h-14" />
          <Skeleton className="h-32" />
        </div>
      ) : (
        <>
          <div className="grid grid-cols-3 gap-4 border-b border-subtle px-5 pb-4" data-totals>
            <Stat size="sm" label="In projects" value={seconds(current.resolvedSeconds)} />
            <Stat size="sm" label="Ambiguous" value={seconds(current.ambiguousSeconds)} />
            <Stat size="sm" label="Without a project" value={seconds(current.unresolvedSeconds)} />
          </div>
          {groups.length === 0 ? (
            <div className="p-5">
              <EmptyState title="No window activity on this day">
                Windows appear here once tracking has recorded some work.
              </EmptyState>
            </div>
          ) : (
            <div>
              <div
                aria-hidden
                className="grid grid-cols-[minmax(0,1fr)_6rem_5rem_8rem] gap-4 px-5 py-2 text-xs font-medium tracking-wide text-muted uppercase"
              >
                <span>Project</span>
                <span className="text-right">
                  Time
                </span>
                <span className="text-right">
                  Windows
                </span>
                <span>Share</span>
              </div>
              {groups.map((g) => {
                const share = total > 0 ? g.seconds / total : 0;
                const isOpen = open.has(g.key);
                return (
                  <Collapsible.Root
                    key={g.key}
                    open={isOpen}
                    onOpenChange={(o) => {
                      const next = new Set(open);
                      if (o) next.add(g.key);
                      else next.delete(g.key);
                      setOpen(next);
                    }}
                    className="border-t border-subtle"
                    data-group={g.key}
                  >
                    <Collapsible.Trigger
                     
                      className="grid w-full grid-cols-[minmax(0,1fr)_6rem_5rem_8rem] items-center gap-4 px-5 py-3 text-left hover:bg-surface-2/60"
                    >
                      <span className="flex min-w-0 items-center gap-2">
                        <ChevronRight
                          size={16}
                          className={cx("shrink-0 text-muted transition-transform", isOpen && "rotate-90")}
                          aria-hidden
                        />
                        <span
                          className={cx(
                            "truncate font-medium",
                            g.tone === "project" ? "text-fg" : g.tone === "ambiguous" ? "text-warn" : "text-muted",
                          )}
                        >
                          {g.label}
                        </span>
                      </span>
                      <span className="text-right font-semibold tabular-nums">
                        {seconds(g.seconds)}
                      </span>
                      <span className="text-right text-muted tabular-nums">
                        {g.activities.length}
                      </span>
                      <span className="flex items-center gap-2">
                        <span className="h-1.5 flex-1 overflow-hidden rounded-full bg-surface-2">
                          <span
                            className={cx(
                              "block h-full rounded-full",
                              g.tone === "project" ? "bg-accent" : g.tone === "ambiguous" ? "bg-warn" : "bg-strong",
                            )}
                            style={{ width: `${share * 100}%` }}
                          />
                        </span>
                        <span className="w-9 text-right text-xs text-muted tabular-nums">{Math.round(share * 100)}%</span>
                      </span>
                    </Collapsible.Trigger>
                    <Collapsible.Content>
                      <ul className="divide-y divide-subtle border-t border-subtle bg-surface-2/40">
                        {g.activities.map((activity) => (
                          <ActivityRow
                            key={activity.activityId}
                            activity={activity}
                            projects={active}
                            name={name}
                            busy={busy}
                            onAssign={(id, project) => void assign(id, project)}
                          />
                        ))}
                      </ul>
                    </Collapsible.Content>
                  </Collapsible.Root>
                );
              })}
            </div>
          )}
        </>
      )}
    </Card>
  );
}
