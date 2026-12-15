// Day review (ADR-0018, Stage 9.5): the selected day's suggested worklog entries, why
// each was suggested and how sure it is, and your decisions. Accepting stores a draft
// entry; rejecting keeps the time unallocated and marks the suggestion. Both can be
// undone. Nothing is approved here, idle time is never treated as unproductive, and
// recorded activity and the dashboard never change.
import { useCallback, useEffect, useMemo, useState } from "react";
import {
  api,
  errorMessage,
  type AllocationChange,
  type AllocationView,
  type Confidence,
  type DayReview,
  type Explanation,
  type Project,
  type SuggestedCategory,
  type SuggestedProject,
  type Suggestion,
} from "../api";
import { CATEGORY_LABEL } from "../lib/categories";
import { formatDuration, formatTime } from "../lib/format";

const CONFIDENCE: Record<Confidence, { label: string; className: string }> = {
  setByYou: { label: "Set by you", className: "bg-indigo-50 text-indigo-800" },
  high: { label: "High", className: "bg-emerald-50 text-emerald-800" },
  medium: { label: "Medium", className: "bg-sky-50 text-sky-800" },
  low: { label: "Low", className: "bg-amber-50 text-amber-800" },
  unresolved: { label: "Undecided", className: "bg-slate-100 text-slate-600" },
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

type Names = (id: number) => string;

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

function projectLabel(p: SuggestedProject, name: Names): string {
  if (p.status === "resolved") return name(p.project);
  if (p.status === "ambiguous") return `Ambiguous: ${p.projects.map(name).join(" or ")}`;
  return "No project";
}

function categoryLabel(c: SuggestedCategory): string {
  if (c.status === "suggested") return CATEGORY_LABEL[c.category];
  if (c.status === "conflict") return `Conflict: ${c.categories.map((x) => CATEGORY_LABEL[x]).join(" or ")}`;
  return "No category";
}

function changeLabel(c: AllocationChange, name: Names): string {
  switch (c.code) {
    case "sliceMissing":
      return `Part of this time (${formatTime(c.slice.start)}–${formatTime(c.slice.end)}) is no longer in the activity log`;
    case "sliceOutsideRow":
      return `Part of this time (${formatTime(c.slice.start)}–${formatTime(c.slice.end)}) no longer matches the recorded activity`;
    case "projectChanged":
      return `The window now points at ${projectLabel(c.after, name)} (was ${projectLabel(c.before, name)})`;
    case "categoryChanged":
      return `Your rules now give ${categoryLabel(c.after)} (was ${categoryLabel(c.before)})`;
    case "evidenceMissing":
      return "A development event it refers to is no longer recorded";
    case "evidenceNotSeenUpstream":
      return "A development event it refers to is no longer returned by its provider (kept locally)";
    case "evidenceUnavailable":
      return "Development events could not be read to check";
  }
}

function Badge({ confidence }: { confidence: Confidence }) {
  const c = CONFIDENCE[confidence];
  return (
    <span className={`rounded px-1.5 py-0.5 text-xs ${c.className}`} data-confidence={confidence}>
      {c.label}
    </span>
  );
}

// ----- timeline -----------------------------------------------------------------------

interface Bar {
  key: string;
  start: string;
  end: string;
  className: string;
  title: string;
}

function Lane({ label, bars, from, span }: { label: string; bars: Bar[]; from: number; span: number }) {
  return (
    <div className="flex items-center gap-2">
      <span className="w-28 shrink-0 text-right text-xs text-slate-500">{label}</span>
      <div className="relative h-4 flex-1 rounded bg-slate-50">
        {bars.map((b) => {
          const left = ((new Date(b.start).getTime() - from) / span) * 100;
          const width = Math.max(0.3, ((new Date(b.end).getTime() - new Date(b.start).getTime()) / span) * 100);
          return (
            <div
              key={b.key}
              className={`absolute top-0 h-4 rounded-sm ${b.className}`}
              style={{ left: `${left}%`, width: `${width}%` }}
              title={b.title}
            />
          );
        })}
      </div>
    </div>
  );
}

function ReviewTimeline({ review }: { review: DayReview }) {
  const span = review.observedSpan;
  if (!span) return null;
  const from = new Date(span.start).getTime();
  const total = Math.max(1, new Date(span.end).getTime() - from);
  const range = (s: string, e: string) => `${formatTime(s)}–${formatTime(e)}`;
  const suggested: Bar[] = review.suggestions.flatMap((s) =>
    s.members.map((m, i) => ({
      key: `${s.suggestionId}-${i}`,
      start: m.start,
      end: m.end,
      className: s.rejected ? "bg-slate-300" : "bg-sky-400",
      title: `${s.rejected ? "Rejected suggestion" : "Suggested"} ${range(m.start, m.end)}`,
    })),
  );
  const yours: Bar[] = review.allocations
    .filter((v) => v.allocation.status !== "rejected")
    .flatMap((v) => {
      const a = v.allocation;
      const className = a.status === "approved" ? "bg-emerald-600" : "bg-emerald-300";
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
              className: "border border-dashed border-emerald-600 bg-white",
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
      className: "bg-slate-200",
      title: `${i.reason === "locked" ? "Locked" : "Idle"} ${range(i.start, i.end)}`,
    })),
    ...review.excluded.map((x, n) => ({
      key: `excluded-${n}`,
      start: x.start,
      end: x.end,
      className: "bg-slate-500",
      title: `Excluded application ${range(x.start, x.end)}`,
    })),
  ];
  return (
    <div className="mt-3 space-y-1" data-timeline>
      <Lane label="Suggested" bars={suggested} from={from} span={total} />
      <Lane label="Your entries" bars={yours} from={from} span={total} />
      <Lane label="Idle and excluded" bars={other} from={from} span={total} />
      <div className="flex items-center gap-2">
        <span className="w-28 shrink-0 text-right text-xs text-slate-500">Your events</span>
        <div className="relative h-3 flex-1">
          {review.markers.map((m) => (
            <div
              key={m.uid}
              className="absolute top-0 h-3 w-0.5 bg-violet-500"
              style={{ left: `${((new Date(m.occurredAt).getTime() - from) / total) * 100}%` }}
              title={`${EVIDENCE_KIND[m.kind] ?? m.kind} at ${formatTime(m.occurredAt)}`}
            />
          ))}
        </div>
      </div>
      <div className="flex justify-between pl-30 text-xs text-slate-400">
        <span>{formatTime(span.start)}</span>
        <span>{formatTime(span.end)}</span>
      </div>
    </div>
  );
}

// ----- suggestions and entries --------------------------------------------------------

function SuggestionRow({
  s,
  name,
  busy,
  rejectedEntry,
  onAccept,
  onReject,
  onUndo,
}: {
  s: Suggestion;
  name: Names;
  busy: boolean;
  rejectedEntry: number | null;
  onAccept: (projectId: number | null) => void;
  onReject: () => void;
  onUndo: (allocationId: number) => void;
}) {
  const candidates = s.project.status === "ambiguous" ? s.project.projects : [];
  const [choice, setChoice] = useState<number | null>(null);
  const hasProject = s.project.status === "resolved" || choice !== null;
  const acceptable = !s.openSession && (hasProject || s.category.status === "suggested");
  return (
    <li
      className={`border-t border-slate-100 py-2 ${s.rejected ? "opacity-60" : ""}`}
      data-suggestion={s.suggestionId}
    >
      <div className="flex flex-wrap items-baseline gap-2">
        <span className="whitespace-nowrap font-mono text-xs text-slate-500">
          {formatTime(s.start)}–{formatTime(s.end)}
        </span>
        <span className="font-medium">{formatDuration(s.durationMs)}</span>
        <span>{projectLabel(s.project, name)}</span>
        <span className="text-slate-500">·</span>
        <span>{categoryLabel(s.category)}</span>
        <Badge confidence={s.confidence.overall} />
        {s.fragmented && <span className="rounded bg-amber-50 px-1.5 py-0.5 text-xs text-amber-800">Fragmented</span>}
        {s.openSession && <span className="rounded bg-sky-50 px-1.5 py-0.5 text-xs text-sky-800">Running</span>}
        {s.rejected && <span className="rounded bg-slate-100 px-1.5 py-0.5 text-xs text-slate-600">Rejected</span>}
      </div>
      <div className="mt-1 text-xs text-slate-500">
        Project: {CONFIDENCE[s.confidence.project].label.toLowerCase()} · category:{" "}
        {CONFIDENCE[s.confidence.category].label.toLowerCase()}
        {(s.interleaved.activeMs > 0 || s.interleaved.idleMs > 0 || s.interleaved.unobservedMs > 0) && (
          <>
            {" "}
            · between its windows: {formatDuration(s.interleaved.activeMs)} other work,{" "}
            {formatDuration(s.interleaved.idleMs)} idle
            {s.interleaved.unobservedMs > 0 && `, ${formatDuration(s.interleaved.unobservedMs)} not recorded`} (not
            counted)
          </>
        )}
      </div>
      <ul className="mt-1 list-disc pl-5 text-xs text-slate-600">
        {s.explanation.map((e, i) => (
          <li key={i} data-code={e.code}>
            {explain(e)}
          </li>
        ))}
      </ul>
      <div className="mt-1 flex flex-wrap items-center gap-2 text-xs">
        {s.rejected ? (
          rejectedEntry !== null && (
            <button
              type="button"
              className="rounded border border-slate-300 px-2 py-0.5"
              disabled={busy}
              onClick={() => onUndo(rejectedEntry)}
            >
              Undo rejection
            </button>
          )
        ) : (
          <>
            {candidates.length > 0 && (
              <label className="flex items-center gap-1 text-slate-600">
                Project:
                <select
                  className="rounded border border-slate-300 px-1 py-0.5"
                  value={choice ?? ""}
                  onChange={(e) => setChoice(e.target.value === "" ? null : Number(e.target.value))}
                >
                  <option value="">{s.category.status === "suggested" ? "None (category only)" : "Choose…"}</option>
                  {candidates.map((p) => (
                    <option key={p} value={p}>
                      {name(p)}
                    </option>
                  ))}
                </select>
              </label>
            )}
            <button
              type="button"
              className="rounded border border-emerald-600 bg-emerald-50 px-2 py-0.5 text-emerald-800 disabled:opacity-50"
              disabled={busy || !acceptable}
              title={
                s.openSession
                  ? "Stop tracking first"
                  : acceptable
                    ? "Store as a draft entry"
                    : "Neither a project nor a category is suggested"
              }
              onClick={() => onAccept(choice)}
            >
              Accept
            </button>
            <button
              type="button"
              className="rounded border border-slate-300 px-2 py-0.5 disabled:opacity-50"
              disabled={busy}
              onClick={onReject}
            >
              Reject
            </button>
          </>
        )}
      </div>
    </li>
  );
}

function EntryRow({
  view,
  name,
  busy,
  onUndo,
}: {
  view: AllocationView;
  name: Names;
  busy: boolean;
  onUndo: () => void;
}) {
  const a = view.allocation;
  const times = a.unobserved
    ? `${formatTime(a.unobserved.start)}–${formatTime(a.unobserved.end)}`
    : a.slices.length > 0
      ? `${formatTime(a.slices[0].start)}–${formatTime(a.slices[a.slices.length - 1].end)}`
      : "";
  const STATUS = { draft: "Draft", approved: "Approved", rejected: "Rejected" } as const;
  return (
    <li className="border-t border-slate-100 py-2" data-allocation={a.id}>
      <div className="flex flex-wrap items-baseline gap-2">
        <span className="whitespace-nowrap font-mono text-xs text-slate-500">{times}</span>
        <span className="font-medium">{formatDuration(view.observedMs + view.unobservedMs)}</span>
        <span>{a.project !== null ? name(a.project) : "No project"}</span>
        <span className="text-slate-500">·</span>
        <span>{a.category ? CATEGORY_LABEL[a.category] : "No category"}</span>
        <span className="rounded bg-slate-100 px-1.5 py-0.5 text-xs text-slate-700" data-status={a.status}>
          {STATUS[a.status]}
        </span>
        {a.origin === "unobserved_manual" && (
          <span className="rounded bg-amber-50 px-1.5 py-0.5 text-xs text-amber-800">Not observed</span>
        )}
        {a.origin === "suggestion_edited" && <span className="text-xs text-slate-500">(suggestion, edited)</span>}
        {a.status !== "approved" && (
          <button
            type="button"
            className="rounded border border-slate-300 px-2 py-0.5 text-xs"
            disabled={busy}
            onClick={onUndo}
          >
            {a.status === "draft" ? "Undo" : "Undo rejection"}
          </button>
        )}
      </div>
      {a.note && <p className="mt-1 text-xs text-slate-600">{a.note}</p>}
      {view.changes.length > 0 && (
        <ul
          className={`mt-1 list-disc pl-5 text-xs ${view.orphaned ? "text-rose-700" : "text-amber-800"}`}
          data-changes
        >
          <li className="list-none -ml-5 font-medium">Changed since you decided (your entry is unchanged):</li>
          {view.changes.map((c, i) => (
            <li key={i}>{changeLabel(c, name)}</li>
          ))}
        </ul>
      )}
    </li>
  );
}

// ----- the panel ----------------------------------------------------------------------

export function DayReviewPanel({
  date,
  refreshKey,
  onError,
}: {
  date: string;
  refreshKey: string;
  onError: (message: string) => void;
}) {
  const [open, setOpen] = useState(false);
  const [review, setReview] = useState<DayReview | null>(null);
  const [projects, setProjects] = useState<Project[]>([]);
  const [busy, setBusy] = useState(false);
  const [showRejected, setShowRejected] = useState(false);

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

  useEffect(() => {
    if (open) void refresh();
  }, [open, refresh, refreshKey]);

  const act = useCallback(
    async (change: () => Promise<unknown>) => {
      setBusy(true);
      try {
        await change();
      } catch (err) {
        onError(errorMessage(err));
      }
      await refresh();
    },
    [onError, refresh],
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

  const t = review?.totals;
  const observedActivity = t ? t.suggestedMs + t.excludedMs + t.allocatedActivityMs : 0;
  const pending = review?.suggestions.filter((s) => !s.rejected) ?? [];
  const rejected = review?.suggestions.filter((s) => s.rejected) ?? [];
  const shown = showRejected ? [...pending, ...rejected] : pending;
  const entries = (review?.allocations ?? []).filter((v) => showRejected || v.allocation.status !== "rejected");

  return (
    <details
      className="mt-6 rounded-md border border-slate-200 bg-white p-4"
      onToggle={(e) => setOpen((e.currentTarget as HTMLDetailsElement).open)}
    >
      <summary className="cursor-pointer font-semibold">Day review</summary>
      <p className="mt-1 text-xs text-slate-500">
        Suggested worklog entries for {date}, built from your windows, your projects and category rules, and your own
        development events. Accepting stores a draft entry; rejecting keeps the time unallocated. Both can be undone.
        Idle time is shown, never counted as unproductive; nothing is approved here, and recorded activity and the
        dashboard never change.
      </p>
      <div className="mt-2 flex flex-wrap items-center gap-2 text-xs">
        <button
          type="button"
          className="rounded border border-slate-200 px-2 py-0.5"
          disabled={busy}
          onClick={() => void refresh()}
        >
          Refresh
        </button>
        <label className="flex items-center gap-1 text-slate-600">
          <input type="checkbox" checked={showRejected} onChange={(e) => setShowRejected(e.target.checked)} />
          Show rejected ({rejected.length})
        </label>
        {busy && <span className="text-slate-500">Loading…</span>}
        {review && !review.evidenceAvailable && (
          <span className="text-amber-800">Development events could not be read; shown without them.</span>
        )}
      </div>

      {review && t && (
        <>
          <dl className="mt-3 grid grid-cols-2 gap-2 text-xs sm:grid-cols-3 lg:grid-cols-6" data-overview>
            {[
              ["Observed activity", observedActivity],
              ["In your entries", t.allocatedActivityMs],
              ["To review", t.suggestedMs],
              ["Idle (shown, not judged)", t.idleMs + t.allocatedIdleMs],
              ["Excluded applications", t.excludedMs],
              ["Added, not observed", t.unobservedManualMs],
            ].map(([label, ms]) => (
              <div key={label as string} className="rounded border border-slate-100 p-2">
                <dt className="text-slate-500">{label}</dt>
                <dd className="text-sm font-medium">{formatDuration(ms as number)}</dd>
              </div>
            ))}
          </dl>
          {t.liveTailMs > 0 && (
            <p className="mt-1 text-xs text-slate-500">
              Plus {formatDuration(t.liveTailMs)} still being tracked (not yet saved).
            </p>
          )}
          {review.anomalyCount > 0 && (
            <p className="mt-1 text-xs text-amber-800">
              {plural(review.anomalyCount, "overlapping record")} found in the log; each instant is counted once.
            </p>
          )}
          <ReviewTimeline review={review} />

          <h3 className="mt-4 text-sm font-semibold">Suggestions ({pending.length})</h3>
          {shown.length === 0 && (
            <p className="mt-1 text-xs text-slate-500">
              {observedActivity === 0 ? "No activity recorded for this day." : "Nothing left to review."}
            </p>
          )}
          <ul className="mt-1">
            {shown.map((s) => (
              <SuggestionRow
                key={s.suggestionId}
                s={s}
                name={name}
                busy={busy}
                rejectedEntry={rejectedBySuggestion.get(s.suggestionId) ?? null}
                onAccept={(projectId) => void act(() => api.acceptSuggestion(date, s.suggestionId, projectId))}
                onReject={() => void act(() => api.rejectSuggestion(date, s.suggestionId))}
                onUndo={(id) => void act(() => api.deleteAllocation(id))}
              />
            ))}
          </ul>

          <h3 className="mt-4 text-sm font-semibold">Your entries ({entries.length})</h3>
          {entries.length === 0 && <p className="mt-1 text-xs text-slate-500">No entries for this day yet.</p>}
          <ul className="mt-1">
            {entries.map((v) => (
              <EntryRow
                key={v.allocation.id}
                view={v}
                name={name}
                busy={busy}
                onUndo={() => void act(() => api.deleteAllocation(v.allocation.id))}
              />
            ))}
          </ul>
        </>
      )}
    </details>
  );
}
