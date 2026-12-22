// Day review (ADR-0018, Stages 9.5–9.6; UI Stage U5): the selected day's suggested
// worklog entries, why each was suggested and how sure it is, and your entries.
// Accepting stores a draft entry; rejecting keeps the time unallocated and marks the
// suggestion. Your entries are edited, split, merged, approved and reopened in
// DayReviewEntries. Nothing is approved without you, idle time is never treated as
// unproductive, and recorded activity and the dashboard never change.
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Check, Download, Info, RefreshCw, Sparkles, Ticket, X } from "lucide-react";
import {
  api,
  errorMessage,
  type Confidence,
  type DayReview,
  type Explanation,
  type Project,
  type Suggestion,
} from "../api";
import { useWindowVisible } from "../hooks/useWindowVisible";
import { CATEGORY_LABEL } from "../lib/categories";
import { categoryLabel, projectLabel, type Names } from "../lib/reviewLabels";
import { formatDuration, formatTime } from "../lib/format";
import {
  Badge,
  Banner,
  Button,
  Card,
  Checkbox,
  Disclosure,
  Dot,
  EmptyState,
  NativeSelect,
  Skeleton,
  Spinner,
  Tooltip,
  cx,
  useToast,
  type Tone,
} from "../ui";
import { DayReviewEntries, type Act } from "./DayReviewEntries";
import { ReviewSection as Section } from "./ReviewSection";

const CONFIDENCE: Record<Confidence, { label: string; tone: Tone }> = {
  setByYou: { label: "Set by you", tone: "accent" },
  high: { label: "High", tone: "success" },
  medium: { label: "Medium", tone: "info" },
  low: { label: "Low", tone: "warn" },
  unresolved: { label: "Undecided", tone: "neutral" },
};

const UNRESOLVED_REASON: Record<string, string> = {
  excluded: "the application is excluded by your privacy rules",
  titleRedacted: "window titles are hidden by your privacy rules",
  noTitle: "the window had no title",
  repositoryNotInProject: "the repository in the title is not assigned to a project",
  weakMatchOnly: "only short or common names matched",
  noMatch: "nothing in the title names a project",
};

const EVIDENCE_KIND: Record<string, string> = {
  commit: "commit",
  pull_request: "pull request",
  merge_request: "merge request",
  review_request: "review request",
  review: "review",
  approval: "approval",
  unapproval: "approval removed",
  review_comment: "review comment",
};

function plural(n: number, word: string): string {
  return `${n} ${word}${n === 1 ? "" : "s"}`;
}

/** One explanation code in words. Explanations carry ids and codes, never titles. */
export function explain(e: Explanation): string {
  const atoms = typeof e.atoms === "number" ? ` (${plural(e.atoms, "window")})` : "";
  switch (e.code) {
    case "manualAssignment":
      return `You assigned these windows to the project${atoms}`;
    case "repositoryInTitle":
      return `A repository of the project is named in the window title${atoms}`;
    case "folderAlias":
      return `A folder alias of the project (“${String(e.alias)}”) is in the window title${atoms}`;
    case "titleKeyword":
      return `The project’s title keyword “${String(e.keyword)}” is in the window title${atoms}`;
    case "repeatedBasis":
      return `The same reason held across ${plural(Number(e.atoms), "window")}`;
    case "shortSingleAtom":
      return "A single window of under a minute";
    case "ambiguousProject":
      return e.reason === "severalRepositories"
        ? `Several repositories are named in the title${atoms}`
        : `Several projects match${atoms}`;
    case "unresolvedProject":
      return `No project: ${UNRESOLVED_REASON[String(e.reason)] ?? String(e.reason)}${atoms}`;
    case "categoryRule":
      return `Your ${e.matchKind === "title_keyword" ? "title keyword" : "application"} rule #${String(e.ruleId)} gives the category${atoms}`;
    case "categoryConflict":
      return "Several of your rules give different categories";
    case "evidenceCategory":
      return `Your development events suggest ${CATEGORY_LABEL[e.category as keyof typeof CATEGORY_LABEL] ?? String(e.category)} (no rule matched)`;
    case "evidenceDisagrees":
      return "Your development events point at another category than your rule";
    case "noCategoryRule":
      return `No category rule matched${atoms}`;
    case "evidenceLinked": {
      const kind = EVIDENCE_KIND[String(e.kind)] ?? String(e.kind);
      return `${plural(Number(e.count), `linked ${kind}`)} of yours in this project`;
    }
    case "noDevEvents":
      return "None of your development events fall in this time";
    case "evidenceUnavailable":
      return "Development events could not be read; shown without them";
    case "fragmented":
      return `Frequent switching (${String(e.switchesPerHour)} switches an hour)`;
    case "openSession":
      return "Tracking is still running for this time";
    default:
      return e.code;
  }
}

function ConfidenceBadge({ confidence }: { confidence: Confidence }) {
  const c = CONFIDENCE[confidence];
  return (
    <Badge tone={c.tone} data-confidence={confidence}>
      {c.label}
    </Badge>
  );
}

// ----- timeline -----------------------------------------------------------------------

interface Bar {
  key: string;
  start: string;
  end: string;
  className: string;
  title: string;
  /** Highlighted together with the suggestion row of this id. */
  suggestionId?: string;
}

function Lane({
  label,
  bars,
  from,
  span,
  hovered,
  onHover,
  height = "h-5",
}: {
  label: string;
  bars: Bar[];
  from: number;
  span: number;
  hovered?: string | null;
  onHover?: (id: string | null) => void;
  height?: string;
}) {
  return (
    <div className="flex items-center gap-3">
      <span className="w-28 shrink-0 text-right text-xs text-muted">{label}</span>
      <div className={cx("relative flex-1 rounded-md bg-surface-2", height)}>
        {bars.map((b) => {
          const left = ((new Date(b.start).getTime() - from) / span) * 100;
          const width = Math.max(0.3, ((new Date(b.end).getTime() - new Date(b.start).getTime()) / span) * 100);
          const lit = hovered != null && b.suggestionId === hovered;
          return (
            <Tooltip key={b.key} content={b.title}>
              <div
                className={cx(
                  "absolute top-0 h-full rounded-[4px] transition-shadow",
                  b.className,
                  lit && "z-10 ring-2 ring-accent ring-offset-1 ring-offset-surface",
                )}
                style={{ left: `${left}%`, width: `${width}%` }}
                onMouseEnter={b.suggestionId && onHover ? () => onHover(b.suggestionId!) : undefined}
                onMouseLeave={b.suggestionId && onHover ? () => onHover(null) : undefined}
              />
            </Tooltip>
          );
        })}
      </div>
    </div>
  );
}

/** Hour ticks between `from` and `to`, at least `minGap` px apart on a `width` px axis. */
function ticks(from: number, to: number, width: number, minGap = 52): number[] {
  const hourPx = (width * 3600_000) / Math.max(1, to - from);
  const step = [1, 2, 3, 4, 6, 12].find((s) => s * hourPx >= minGap) ?? 24;
  const first = new Date(from);
  first.setMinutes(0, 0, 0);
  first.setHours(first.getHours() + 1);
  const out: number[] = [];
  for (let t = first.getTime(); t < to; t += step * 3600_000) out.push(t);
  return out;
}

/** Start and end times, with hour marks wherever they fit without overlapping. */
function Axis({ from, to, start, end }: { from: number; to: number; start: string; end: string }) {
  const ref = useRef<HTMLDivElement>(null);
  const [width, setWidth] = useState(0);
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    const observer = new ResizeObserver(([entry]) => setWidth(entry.contentRect.width));
    observer.observe(el);
    return () => observer.disconnect();
  }, []);
  const total = Math.max(1, to - from);
  const px = (t: number) => ((t - from) / total) * width;
  // Keep hour marks clear of the start and end labels.
  const edge = 64;
  return (
    <div ref={ref} className="relative h-4 flex-1 text-xs text-faint tabular-nums">
      <span className="absolute left-0">{formatTime(start)}</span>
      {width > 0 &&
        ticks(from, to, width).map((t) =>
          px(t) >= edge && width - px(t) >= edge ? (
            <span key={t} className="absolute -translate-x-1/2" style={{ left: px(t) }}>
              {new Date(t).toLocaleTimeString([], { hour: "numeric" })}
            </span>
          ) : null,
        )}
      <span className="absolute right-0">{formatTime(end)}</span>
    </div>
  );
}

function ReviewTimeline({
  review,
  hovered,
  onHover,
}: {
  review: DayReview;
  hovered: string | null;
  onHover: (id: string | null) => void;
}) {
  // The axis covers the observed span and any time you added outside it.
  const added = review.allocations.flatMap((v) => (v.allocation.unobserved ? [v.allocation.unobserved] : []));
  const bounds = [...(review.observedSpan ? [review.observedSpan] : []), ...added];
  if (bounds.length === 0) return null;
  const span = {
    start: bounds.reduce((m, b) => (Date.parse(b.start) < Date.parse(m) ? b.start : m), bounds[0].start),
    end: bounds.reduce((m, b) => (Date.parse(b.end) > Date.parse(m) ? b.end : m), bounds[0].end),
  };
  const from = new Date(span.start).getTime();
  const to = new Date(span.end).getTime();
  const total = Math.max(1, to - from);
  const range = (s: string, e: string) => `${formatTime(s)}–${formatTime(e)}`;
  const suggested: Bar[] = review.suggestions.flatMap((s) =>
    s.members.map((m, i) => ({
      key: `${s.suggestionId}-${i}`,
      start: m.start,
      end: m.end,
      className: s.rejected ? "bg-strong" : "bg-sky-400 dark:bg-sky-500",
      title: `${s.rejected ? "Rejected suggestion" : "Suggested"} ${range(m.start, m.end)}`,
      suggestionId: s.suggestionId,
    })),
  );
  const yours: Bar[] = review.allocations
    .filter((v) => v.allocation.status !== "rejected")
    .flatMap((v) => {
      const a = v.allocation;
      const className = a.status === "approved" ? "bg-active" : "bg-active/45";
      const slices = a.slices.map((s, i) => ({
        key: `${a.id}-${i}`,
        start: s.start,
        end: s.end,
        className,
        title: `${a.status === "approved" ? "Approved" : "Draft"} entry ${range(s.start, s.end)}`,
      }));
      return a.unobserved
        ? [
            ...slices,
            {
              key: `${a.id}-u`,
              start: a.unobserved.start,
              end: a.unobserved.end,
              className: "border border-dashed border-active bg-surface",
              title: `Added time (not observed) ${range(a.unobserved.start, a.unobserved.end)}`,
            },
          ]
        : slices;
    });
  const other: Bar[] = [
    ...review.idle.map((i, n) => ({
      key: `idle-${n}`,
      start: i.start,
      end: i.end,
      className: i.reason === "locked" ? "bg-locked" : "bg-idle",
      title: `${i.reason === "locked" ? "Locked" : "Idle"} ${range(i.start, i.end)}`,
    })),
    ...review.excluded.map((x, n) => ({
      key: `excluded-${n}`,
      start: x.start,
      end: x.end,
      className: "bg-muted/60",
      title: `Excluded application ${range(x.start, x.end)}`,
    })),
  ];
  const pos = (t: number) => `${((t - from) / total) * 100}%`;
  return (
    <div className="space-y-1.5" data-timeline>
      <Lane label="Suggested" bars={suggested} from={from} span={total} hovered={hovered} onHover={onHover} />
      <Lane label="Your entries" bars={yours} from={from} span={total} />
      <Lane label="Idle and excluded" bars={other} from={from} span={total} />
      <div className="flex items-center gap-3">
        <span className="w-28 shrink-0 text-right text-xs text-muted">Your events</span>
        <div className="relative h-4 flex-1">
          {review.markers.map((m) => (
            <Tooltip key={m.uid} content={`${EVIDENCE_KIND[m.kind] ?? m.kind} at ${formatTime(m.occurredAt)}`}>
              <div
                className="absolute top-0 h-4 w-1 -translate-x-1/2 rounded-full bg-evidence"
                style={{ left: pos(new Date(m.occurredAt).getTime()) }}
              />
            </Tooltip>
          ))}
        </div>
      </div>
      <div className="flex gap-3">
        <span className="w-28 shrink-0" />
        <Axis from={from} to={to} start={span.start} end={span.end} />
      </div>
      <ul className="flex flex-wrap gap-x-4 gap-y-1 pt-1 pl-31 text-xs text-muted">
        <li className="flex items-center gap-1.5"><Dot className="bg-sky-400 dark:bg-sky-500" /> Suggested</li>
        <li className="flex items-center gap-1.5"><Dot className="bg-active/45" /> Draft</li>
        <li className="flex items-center gap-1.5"><Dot className="bg-active" /> Approved</li>
        <li className="flex items-center gap-1.5"><Dot className="bg-idle" /> Idle</li>
        <li className="flex items-center gap-1.5"><Dot className="bg-locked" /> Locked</li>
        <li className="flex items-center gap-1.5"><Dot className="bg-muted/60" /> Excluded</li>
        <li className="flex items-center gap-1.5"><Dot className="bg-evidence" /> Your events</li>
      </ul>
    </div>
  );
}

// ----- suggestions --------------------------------------------------------------------

function SuggestionRow({
  s,
  name,
  busy,
  rejectedEntry,
  hovered,
  onHover,
  onAccept,
  onReject,
  onUndo,
}: {
  s: Suggestion;
  name: Names;
  busy: boolean;
  rejectedEntry: number | null;
  hovered: boolean;
  onHover: (on: boolean) => void;
  onAccept: (projectId: number | null) => void;
  onReject: () => void;
  onUndo: (allocationId: number) => void;
}) {
  const candidates = s.project.status === "ambiguous" ? s.project.projects : [];
  const [choice, setChoice] = useState<number | null>(null);
  const hasProject = s.project.status === "resolved" || choice !== null;
  const acceptable = !s.openSession && (hasProject || s.category.status === "suggested");
  const whyNot = s.openSession
    ? "Stop tracking first"
    : acceptable
      ? null
      : candidates.length > 0
        ? "Choose a project first"
        : "Neither a project nor a category is suggested";
  const interleaved = s.interleaved.activeMs > 0 || s.interleaved.idleMs > 0 || s.interleaved.unobservedMs > 0;
  return (
    <li
      className={cx(
        "rounded-lg border bg-surface px-4 py-3 transition-colors",
        hovered ? "border-accent" : "border-subtle",
        s.rejected && "opacity-60",
      )}
      data-suggestion={s.suggestionId}
      onMouseEnter={() => onHover(true)}
      onMouseLeave={() => onHover(false)}
    >
      <div className="flex flex-wrap items-center gap-x-3 gap-y-2">
        <div className="min-w-0 flex-1 basis-64">
          <div className="flex flex-wrap items-baseline gap-x-2">
            <span className="font-semibold text-fg tabular-nums">{formatDuration(s.durationMs)}</span>
            <span className="text-sm text-muted tabular-nums">
              {formatTime(s.start)}–{formatTime(s.end)}
            </span>
          </div>
          <div className="mt-0.5 flex flex-wrap items-center gap-x-2 gap-y-1">
            <span className={cx("font-medium", s.project.status === "resolved" ? "text-fg" : "text-muted")}>
              {projectLabel(s.project, name)}
            </span>
            <span className="text-faint">·</span>
            <span className="text-muted">{categoryLabel(s.category)}</span>
            <ConfidenceBadge confidence={s.confidence.overall} />
            {s.fragmented && <Badge tone="warn">Fragmented</Badge>}
            {s.openSession && <Badge tone="info">Running</Badge>}
            {s.rejected && <Badge>Rejected</Badge>}
          </div>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          {s.rejected ? (
            rejectedEntry !== null && (
              <Button size="sm" disabled={busy} onClick={() => onUndo(rejectedEntry)}>
                Undo rejection
              </Button>
            )
          ) : (
            <>
              {candidates.length > 0 && (
                <NativeSelect
                  size="sm"
                  className="w-52!"
                  aria-label="Project for this suggestion"
                  value={choice ?? ""}
                  onChange={(e) => setChoice(e.target.value === "" ? null : Number(e.target.value))}
                >
                  <option value="">{s.category.status === "suggested" ? "No project (category only)" : "Choose project…"}</option>
                  {candidates.map((p) => (
                    <option key={p} value={p}>
                      {name(p)}
                    </option>
                  ))}
                </NativeSelect>
              )}
              <Button size="sm" variant="ghost" icon={<X size={14} />} disabled={busy} onClick={onReject}>
                Reject
              </Button>
              <Tooltip content={whyNot ?? "Store as a draft entry"}>
                {/* The span keeps the tooltip working while the button is disabled. */}
                <span tabIndex={whyNot ? 0 : -1} className="inline-flex rounded-control">
                  <Button
                    size="sm"
                    variant="primary"
                    icon={<Check size={14} />}
                    disabled={busy || !acceptable}
                    onClick={() => onAccept(choice)}
                  >
                    Accept
                  </Button>
                </span>
              </Tooltip>
            </>
          )}
        </div>
      </div>
      <Disclosure summary="Why?" className="mt-2">
        <div className="rounded-md bg-surface-2 px-3 py-2 text-sm">
          <p className="text-muted">
            Project: {CONFIDENCE[s.confidence.project].label.toLowerCase()} · category:{" "}
            {CONFIDENCE[s.confidence.category].label.toLowerCase()}
          </p>
          {interleaved && (
            <p className="mt-1 text-muted">
              Between its windows: {formatDuration(s.interleaved.activeMs)} other work,{" "}
              {formatDuration(s.interleaved.idleMs)} idle
              {s.interleaved.unobservedMs > 0 && `, ${formatDuration(s.interleaved.unobservedMs)} not recorded`} (not
              counted)
            </p>
          )}
          <ul className="mt-1.5 list-disc space-y-0.5 pl-5 text-fg/85">
            {s.explanation.map((e, i) => (
              <li key={i} data-code={e.code}>
                {explain(e)}
              </li>
            ))}
          </ul>
        </div>
      </Disclosure>
    </li>
  );
}

// ----- the panel ----------------------------------------------------------------------

const SUCCESS = {
  accept: "Accepted as a draft entry",
  reject: "Suggestion rejected; its time stays unallocated",
  undo: "Rejection undone",
};

export function DayReviewPanel({
  date,
  refreshKey,
  onError,
  onExport,
  onLogToJira,
}: {
  date: string;
  refreshKey: string;
  onError: (message: string) => void;
  onExport: () => void;
  onLogToJira: () => void;
}) {
  const toast = useToast();
  const [review, setReview] = useState<DayReview | null>(null);
  const [projects, setProjects] = useState<Project[]>([]);
  const [busy, setBusy] = useState(false);
  const [showRejected, setShowRejected] = useState(false);
  const [hovered, setHovered] = useState<string | null>(null);
  const visible = useWindowVisible();

  const refresh = useCallback(async () => {
    setBusy(true);
    try {
      const [day, overview] = await Promise.all([api.getDayReview(date), api.getProjectOverview()]);
      setReview(day);
      setProjects(overview.projects);
    } catch (err) {
      onError(errorMessage(err));
    } finally {
      setBusy(false);
    }
  }, [date, onError]);

  // Waits while the window is hidden; showing it reloads once.
  useEffect(() => {
    if (visible) void refresh();
  }, [visible, refresh, refreshKey]);

  const act: Act = useCallback(
    /** Runs a change and reloads the day; resolves to whether the change was stored. */
    async (change, success) => {
      setBusy(true);
      let stored = true;
      try {
        await change();
        if (success) toast.success(success);
      } catch (err) {
        stored = false;
        toast.error("The change was not saved", errorMessage(err));
      }
      await refresh();
      return stored;
    },
    [refresh, toast],
  );

  const name = useCallback(
    (id: number) => projects.find((p) => p.id === id)?.name ?? `project ${id}`,
    [projects],
  );
  const rejectedBySuggestion = useMemo(() => {
    const map = new Map<string, number>();
    for (const v of review?.allocations ?? []) {
      if (v.allocation.status === "rejected" && v.allocation.suggestionId) {
        map.set(v.allocation.suggestionId, v.allocation.id);
      }
    }
    return map;
  }, [review]);

  // A review of another date is stale while the new one loads.
  const current = review?.date === date ? review : null;
  const t = current?.totals;
  const observedActivity = t ? t.suggestedMs + t.excludedMs + t.allocatedActivityMs : 0;
  const pending = current?.suggestions.filter((s) => !s.rejected) ?? [];
  const rejected = current?.suggestions.filter((s) => s.rejected) ?? [];
  const shown = showRejected ? [...pending, ...rejected] : pending;

  const toolbar = (
    <div className="mb-5 flex flex-wrap items-center gap-3">
      <p className="min-w-0 flex-1 text-base text-muted">
        Accept suggestions as drafts, then approve your entries. Idle time is shown, never judged.
      </p>
      {busy && <Spinner label="Loading…" />}
      <Checkbox
        label={`Show rejected (${rejected.length})`}
        checked={showRejected}
        onChange={(e) => setShowRejected(e.target.checked)}
      />
      <Button size="sm" icon={<RefreshCw size={14} />} disabled={busy} onClick={() => void refresh()}>
        Refresh
      </Button>
      <Button size="sm" icon={<Download size={14} />} onClick={onExport}>
        Export…
      </Button>
      <Button size="sm" icon={<Ticket size={14} />} onClick={onLogToJira}>
        Log to Jira…
      </Button>
    </div>
  );

  if (!current || !t) {
    return (
      <div data-review>
        {toolbar}
        <div className="space-y-4" aria-busy="true" aria-label="Loading">
          <Skeleton className="h-24 rounded-card" />
          <Skeleton className="h-36 rounded-card" />
          <Skeleton className="h-48 rounded-card" />
        </div>
      </div>
    );
  }

  return (
    <div data-review>
      {toolbar}
      <Disclosure summary="How suggestions work" className="-mt-3 mb-5">
        <p className="max-w-3xl text-sm text-muted">
          Suggested worklog entries for {date} are built from your windows, your projects and category rules, and your
          own development events. Accepting stores a draft entry; rejecting keeps the time unallocated. Edit, split,
          merge and approve your entries; every change is kept in the entry’s history. Idle time is shown, never
          counted as unproductive; nothing is approved without you, and recorded activity and the Today page never
          change.
        </p>
      </Disclosure>

      {!current.evidenceAvailable && (
        <Banner tone="warn" className="mb-4">
          Development events could not be read; suggestions are shown without them.
        </Banner>
      )}

      <Card className="p-5">
        <dl className="grid grid-cols-2 gap-x-6 gap-y-4 sm:grid-cols-3 xl:grid-cols-6" data-overview>
          {(
            [
              ["Observed activity", observedActivity],
              ["In your entries", t.allocatedActivityMs],
              ["To review", t.suggestedMs],
              ["Idle (shown, not judged)", t.idleMs + t.allocatedIdleMs],
              ["Excluded applications", t.excludedMs],
              ["Added, not observed", t.unobservedManualMs],
            ] as const
          ).map(([label, ms]) => (
            <div key={label}>
              <dt className="text-xs font-medium tracking-wide text-muted uppercase">{label}</dt>
              <dd className="mt-1 text-lg font-semibold text-fg tabular-nums">{formatDuration(ms)}</dd>
            </div>
          ))}
        </dl>
        {(t.liveTailMs > 0 || current.anomalyCount > 0) && (
          <div className="mt-3 space-y-0.5 text-sm">
            {t.liveTailMs > 0 && (
              <p className="flex items-center gap-1.5 text-muted">
                <Info size={14} aria-hidden /> Plus {formatDuration(t.liveTailMs)} still being tracked (not yet saved).
              </p>
            )}
            {current.anomalyCount > 0 && (
              <p className="text-warn">
                {plural(current.anomalyCount, "overlapping record")} found in the log; each instant is counted once.
              </p>
            )}
          </div>
        )}
        <div className="mt-5 border-t border-subtle pt-4">
          <ReviewTimeline review={current} hovered={hovered} onHover={setHovered} />
        </div>
      </Card>

      <div className="mt-6 grid gap-8 min-[1500px]:grid-cols-2">
        <Section title="To review" count={pending.length}>
          {shown.length === 0 ? (
            <EmptyState
              icon={observedActivity === 0 ? undefined : <Sparkles size={20} />}
              title={observedActivity === 0 ? "No activity recorded for this day" : "Nothing left to review"}
            >
              {observedActivity === 0
                ? "Suggestions appear here once tracking has recorded some work."
                : "Approve your drafts to include them in the export."}
            </EmptyState>
          ) : (
            <ul className="space-y-2">
              {shown.map((s) => (
                <SuggestionRow
                  key={s.suggestionId}
                  s={s}
                  name={name}
                  busy={busy}
                  rejectedEntry={rejectedBySuggestion.get(s.suggestionId) ?? null}
                  hovered={hovered === s.suggestionId}
                  onHover={(on) => setHovered(on ? s.suggestionId : null)}
                  onAccept={(projectId) =>
                    void act(() => api.acceptSuggestion(date, s.suggestionId, projectId), SUCCESS.accept)
                  }
                  onReject={() => void act(() => api.rejectSuggestion(date, s.suggestionId), SUCCESS.reject)}
                  onUndo={(id) => void act(() => api.deleteAllocation(id), SUCCESS.undo)}
                />
              ))}
            </ul>
          )}
        </Section>

        <DayReviewEntries
          review={current}
          date={date}
          projects={projects}
          name={name}
          busy={busy}
          act={act}
          showRejected={showRejected}
          onError={onError}
        />
      </div>
    </div>
  );
}

