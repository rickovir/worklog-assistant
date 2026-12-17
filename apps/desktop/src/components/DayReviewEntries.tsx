// Your entries in the day review (ADR-0018, Stage 9.6): edit a draft's project,
// category and note, split and merge drafts, approve (one or several, all or nothing),
// reject and reopen, make entries from chosen activity or idle time, and add time that
// was not observed. Every change is validated by the backend in one transaction and
// written to the entry's history, shown here as readable differences. Time that was
// not observed is always listed and totalled apart from observed time. Approving an
// entry that changed since you decided asks first (ADR-0019, Stage 10.5), because
// approved entries are what the JSON export carries.
import { useEffect, useMemo, useState } from "react";
import {
  api,
  errorMessage,
  type ActivityCategory,
  type Allocation,
  type AllocationEvent,
  type AllocationView,
  type DayReview,
  type Project,
  type Slice,
} from "../api";
import { CATEGORY_LABEL } from "../lib/categories";
import { formatDuration, formatTime } from "../lib/format";
import { changeLabel, type Names } from "../lib/reviewLabels";

const MAX_NOTE = 2000;
const CATEGORIES = Object.keys(CATEGORY_LABEL) as ActivityCategory[];
const STATUS = { draft: "Draft", approved: "Approved", rejected: "Rejected" } as const;
const BUTTON = "rounded border border-slate-300 px-2 py-0.5 text-xs disabled:opacity-50";
const PRIMARY = "rounded border border-emerald-600 bg-emerald-50 px-2 py-0.5 text-xs text-emerald-800 disabled:opacity-50";

/** Runs a change and reloads; resolves to whether it was stored (forms stay open otherwise). */
type Act = (change: () => Promise<unknown>) => Promise<boolean>;

// ----- local times --------------------------------------------------------------------

/** The instant of local `hhmm` on local `date`, or null. */
function atLocal(date: string, hhmm: string): string | null {
  if (!/^\d{2}:\d{2}$/.test(hhmm)) return null;
  const d = new Date(`${date}T${hhmm}:00`);
  return Number.isNaN(d.getTime()) ? null : d.toISOString();
}

function ms(s: { start: string; end: string }): number {
  return new Date(s.end).getTime() - new Date(s.start).getTime();
}

function span(a: Allocation): string {
  if (a.unobserved) return `${formatTime(a.unobserved.start)}–${formatTime(a.unobserved.end)}`;
  if (a.slices.length === 0) return "";
  return `${formatTime(a.slices[0].start)}–${formatTime(a.slices[a.slices.length - 1].end)}`;
}

function startOf(a: Allocation): number {
  return new Date(a.unobserved?.start ?? a.slices[0]?.start ?? a.createdAt).getTime();
}

// ----- project, category and note -----------------------------------------------------

interface Fields {
  project: number | null;
  category: ActivityCategory | null;
  note: string;
}

function FieldsForm({
  value,
  onChange,
  projects,
  name,
}: {
  value: Fields;
  onChange: (v: Fields) => void;
  projects: Project[];
  name: Names;
}) {
  const active = projects.filter((p) => p.archivedAt === null);
  const keepsArchived = value.project !== null && !active.some((p) => p.id === value.project);
  return (
    <div className="grid gap-2 text-xs sm:grid-cols-2">
      <label className="flex flex-col gap-0.5 text-slate-600">
        Project
        <select
          className="rounded border border-slate-300 px-1 py-0.5"
          value={value.project ?? ""}
          onChange={(e) => onChange({ ...value, project: e.target.value === "" ? null : Number(e.target.value) })}
          data-field="project"
        >
          <option value="">No project</option>
          {keepsArchived && value.project !== null && (
            <option value={value.project}>{name(value.project)} (archived; kept as it is)</option>
          )}
          {active.map((p) => (
            <option key={p.id} value={p.id}>
              {p.name}
            </option>
          ))}
        </select>
      </label>
      <label className="flex flex-col gap-0.5 text-slate-600">
        Category
        <select
          className="rounded border border-slate-300 px-1 py-0.5"
          value={value.category ?? ""}
          onChange={(e) =>
            onChange({ ...value, category: e.target.value === "" ? null : (e.target.value as ActivityCategory) })
          }
          data-field="category"
        >
          <option value="">No category</option>
          {CATEGORIES.map((c) => (
            <option key={c} value={c}>
              {CATEGORY_LABEL[c]}
            </option>
          ))}
        </select>
      </label>
      <label className="flex flex-col gap-0.5 text-slate-600 sm:col-span-2">
        <span>
          Note <span className="text-slate-400">({value.note.length}/{MAX_NOTE})</span>
        </span>
        <textarea
          className="rounded border border-slate-300 px-1 py-0.5"
          rows={2}
          maxLength={MAX_NOTE}
          value={value.note}
          onChange={(e) => onChange({ ...value, note: e.target.value })}
          data-field="note"
        />
      </label>
    </div>
  );
}

function noteOrNull(note: string): string | null {
  const trimmed = note.trim();
  return trimmed === "" ? null : trimmed;
}

function EditForm({
  a,
  projects,
  name,
  busy,
  act,
  onDone,
}: {
  a: Allocation;
  projects: Project[];
  name: Names;
  busy: boolean;
  act: Act;
  onDone: () => void;
}) {
  const [value, setValue] = useState<Fields>({ project: a.project, category: a.category, note: a.note ?? "" });
  return (
    <div className="mt-2 rounded border border-slate-200 bg-slate-50 p-2" data-editor="edit">
      <FieldsForm value={value} onChange={setValue} projects={projects} name={name} />
      <div className="mt-2 flex gap-2">
        <button
          type="button"
          className={PRIMARY}
          disabled={busy}
          onClick={() =>
            void act(() => api.editAllocation(a.id, value.project, value.category, noteOrNull(value.note))).then(
              (ok) => ok && onDone(),
            )
          }
        >
          Save
        </button>
        <button type="button" className={BUTTON} onClick={onDone}>
          Cancel
        </button>
      </div>
    </div>
  );
}

// ----- split --------------------------------------------------------------------------

function SplitForm({
  a,
  date,
  busy,
  act,
  onDone,
}: {
  a: Allocation;
  date: string;
  busy: boolean;
  act: Act;
  onDone: () => void;
}) {
  const unobserved = a.unobserved !== null;
  const [mode, setMode] = useState<"at" | "slices">("at");
  const [time, setTime] = useState("");
  const [chosen, setChosen] = useState<Set<number>>(new Set());
  const at = atLocal(date, time);
  const ready = mode === "at" ? at !== null : chosen.size > 0 && chosen.size < a.slices.length;
  const submit = () => {
    const split =
      mode === "at" && at !== null
        ? ({ kind: "at", at } as const)
        : ({ kind: "slices", slices: a.slices.filter((_, i) => chosen.has(i)) } as const);
    void act(() => api.splitAllocation(a.id, split)).then((ok) => ok && onDone());
  };
  return (
    <div className="mt-2 rounded border border-slate-200 bg-slate-50 p-2 text-xs" data-editor="split">
      {!unobserved && (
        <div className="mb-1 flex gap-3 text-slate-600">
          <label className="flex items-center gap-1">
            <input type="radio" checked={mode === "at"} onChange={() => setMode("at")} /> At a time
          </label>
          <label className="flex items-center gap-1">
            <input type="radio" checked={mode === "slices"} onChange={() => setMode("slices")} /> By chosen ranges
          </label>
        </div>
      )}
      {mode === "at" ? (
        <label className="flex items-center gap-1 text-slate-600">
          Time after which it moves to a new entry:
          <input
            type="time"
            className="rounded border border-slate-300 px-1 py-0.5"
            value={time}
            onChange={(e) => setTime(e.target.value)}
            data-field="split-at"
          />
          <span className="text-slate-400">(within {span(a)})</span>
        </label>
      ) : (
        <ul className="space-y-0.5">
          <li className="text-slate-600">Ranges that move to a new entry:</li>
          {a.slices.map((s, i) => (
            <li key={i}>
              <label className="flex items-center gap-1">
                <input
                  type="checkbox"
                  checked={chosen.has(i)}
                  onChange={(e) => {
                    const next = new Set(chosen);
                    if (e.target.checked) next.add(i);
                    else next.delete(i);
                    setChosen(next);
                  }}
                />
                <span className="font-mono">
                  {formatTime(s.start)}–{formatTime(s.end)}
                </span>
                <span className="text-slate-500">
                  {s.source.kind === "idle" ? "idle" : "activity"} · {formatDuration(ms(s))}
                </span>
              </label>
            </li>
          ))}
        </ul>
      )}
      <p className="mt-1 text-slate-500">Both parts keep the project, category and note.</p>
      <div className="mt-2 flex gap-2">
        <button type="button" className={PRIMARY} disabled={busy || !ready} onClick={submit}>
          Split
        </button>
        <button type="button" className={BUTTON} onClick={onDone}>
          Cancel
        </button>
      </div>
    </div>
  );
}

// ----- history ------------------------------------------------------------------------

type Snapshot = Pick<
  Allocation,
  "id" | "project" | "category" | "note" | "status" | "origin" | "slices" | "unobserved" | "evidence"
>;

const ORIGIN: Record<Allocation["origin"], string> = {
  suggestion: "suggestion",
  suggestion_edited: "suggestion, edited",
  manual: "chosen by you",
  unobserved_manual: "added, not observed",
};

const ACTION: Record<AllocationEvent["action"], string> = {
  create: "Created",
  edit: "Edited",
  split: "Split",
  merge: "Merged",
  approve: "Approved",
  reject: "Rejected",
  reopen: "Reopened",
  delete_draft: "Deleted",
};

function isSnapshot(v: unknown): v is Snapshot {
  return typeof v === "object" && v !== null && "status" in v && "slices" in v;
}

function timeOf(s: Snapshot): string {
  if (s.unobserved) return `${formatTime(s.unobserved.start)}–${formatTime(s.unobserved.end)} not observed`;
  const total = s.slices.reduce((sum, x) => sum + ms(x), 0);
  if (s.slices.length === 0) return "none";
  return `${formatTime(s.slices[0].start)}–${formatTime(s.slices[s.slices.length - 1].end)}, ${formatDuration(total)} in ${s.slices.length} range${s.slices.length === 1 ? "" : "s"}`;
}

function fieldsOf(s: Snapshot, name: Names): [string, string][] {
  return [
    ["Project", s.project !== null ? name(s.project) : "none"],
    ["Category", s.category ? CATEGORY_LABEL[s.category] : "none"],
    ["Note", s.note ? `“${s.note}”` : "none"],
    ["Status", STATUS[s.status].toLowerCase()],
    ["Origin", ORIGIN[s.origin]],
    ["Time", timeOf(s)],
    ["Linked events", String(s.evidence.length)],
  ];
}

/** The fields that differ, as "Field: before → after". */
export function diffSnapshots(before: Snapshot, after: Snapshot, name: Names): string[] {
  const b = fieldsOf(before, name);
  return fieldsOf(after, name)
    .map(([label, v], i) => (v === b[i][1] ? null : `${label}: ${b[i][1]} → ${v}`))
    .filter((line): line is string => line !== null);
}

function summary(s: Snapshot, name: Names): string[] {
  return fieldsOf(s, name).map(([label, v]) => `${label}: ${v}`);
}

/** Readable lines for one event. Snapshots hold ids, times and codes, never titles. */
export function describeEvent(e: AllocationEvent, self: number, name: Names): string[] {
  const { before, after } = e;
  switch (e.action) {
    case "split": {
      const parts = after as { kept?: unknown; new?: unknown } | null;
      if (!isSnapshot(before) || !parts || !isSnapshot(parts.kept) || !isSnapshot(parts.new)) return [];
      if (e.allocationId !== self) {
        return [`Split off entry #${e.allocationId}`, ...summary(parts.new, name)];
      }
      return [
        ...diffSnapshots(before, parts.kept, name),
        `Moved to new entry #${parts.new.id}: ${timeOf(parts.new)}`,
      ];
    }
    case "merge": {
      const parts = before as { target?: unknown; merged?: unknown[] } | null;
      if (!parts || !isSnapshot(parts.target) || !isSnapshot(after)) return [];
      const merged = (parts.merged ?? []).filter(isSnapshot);
      if (e.allocationId !== self) return [`Merged into entry #${e.allocationId}`];
      return [
        `Merged in ${merged.map((m) => `#${m.id} (${timeOf(m)})`).join(", ")}`,
        ...diffSnapshots(parts.target, after, name),
      ];
    }
    default:
      if (isSnapshot(before) && isSnapshot(after)) return diffSnapshots(before, after, name);
      if (isSnapshot(after)) return summary(after, name);
      if (isSnapshot(before)) return [`Removed: ${timeOf(before)}`];
      return [];
  }
}

function HistoryDrawer({ a, name, onClose }: { a: Allocation; name: Names; onClose: () => void }) {
  const [events, setEvents] = useState<AllocationEvent[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    let live = true;
    api
      .allocationHistory(a.id)
      .then((list) => live && setEvents(list))
      .catch((err) => live && setError(errorMessage(err)));
    return () => {
      live = false;
    };
  }, [a.id, a.updatedAt]);
  return (
    <aside
      className="fixed inset-y-0 right-0 z-20 w-full max-w-md overflow-y-auto border-l border-slate-200 bg-white p-4 shadow-xl"
      aria-label={`History of entry ${a.id}`}
      data-history={a.id}
    >
      <div className="flex items-baseline justify-between">
        <h3 className="text-sm font-semibold">History of entry #{a.id}</h3>
        <button type="button" className={BUTTON} onClick={onClose}>
          Close
        </button>
      </div>
      <p className="mt-1 text-xs text-slate-500">
        Every change, oldest first. The log is append-only; it holds times, ids and codes, never window titles.
      </p>
      {error && <p className="mt-2 text-xs text-rose-700">{error}</p>}
      {events === null && !error && <p className="mt-2 text-xs text-slate-500">Loading…</p>}
      <ol className="mt-2 space-y-2">
        {(events ?? []).map((e) => {
          const lines = describeEvent(e, a.id, name);
          return (
            <li key={e.id} className="rounded border border-slate-100 p-2 text-xs" data-action={e.action}>
              <div className="flex justify-between">
                <span className="font-medium">{ACTION[e.action] ?? e.action}</span>
                <span className="text-slate-500">{new Date(e.at).toLocaleString()}</span>
              </div>
              {lines.length > 0 ? (
                <ul className="mt-1 list-disc pl-4 text-slate-600">
                  {lines.map((l, i) => (
                    <li key={i}>{l}</li>
                  ))}
                </ul>
              ) : (
                e.action !== "approve" &&
                e.action !== "reopen" && <p className="mt-1 text-slate-500">No field changed.</p>
              )}
            </li>
          );
        })}
      </ol>
    </aside>
  );
}

// ----- approving changed entries ------------------------------------------------------

/**
 * Inline confirmation before approving entries that changed since you decided. Lists the
 * changes in the entry list's own words; only "Approve anyway" approves.
 */
function ApproveWarning({
  changed,
  total,
  name,
  busy,
  onConfirm,
  onCancel,
}: {
  changed: AllocationView[];
  total: number;
  name: Names;
  busy: boolean;
  onConfirm: () => void;
  onCancel: () => void;
}) {
  const one = total === 1;
  return (
    <div
      role="alertdialog"
      aria-label="Approve changed entries"
      className="mt-2 rounded border border-amber-300 bg-amber-50 p-2 text-xs text-amber-900"
      data-approve-warning
    >
      <p className="font-medium">
        {total === 1
          ? "This entry changed since you decided:"
          : `${changed.length} of the ${total} entries changed since you decided:`}
      </p>
      <ul className="mt-1 space-y-1">
        {changed.map((v) => (
          <li key={v.allocation.id}>
            {total > 1 && (
              <span className="font-mono">
                #{v.allocation.id} {span(v.allocation)}
              </span>
            )}
            <ul className="list-disc pl-5">
              {v.changes.map((c, i) => (
                <li key={i}>{changeLabel(c, name)}</li>
              ))}
            </ul>
          </li>
        ))}
      </ul>
      <p className="mt-1">
        Approving keeps {one ? "the entry" : "these entries"} as {one ? "it is" : "they are"}, and approved entries
        are what the JSON export contains.
      </p>
      <div className="mt-2 flex gap-2">
        <button type="button" className={PRIMARY} disabled={busy} onClick={onConfirm}>
          Approve anyway
        </button>
        <button type="button" className={BUTTON} onClick={onCancel}>
          Cancel
        </button>
      </div>
    </div>
  );
}

// ----- one entry ----------------------------------------------------------------------

function EntryRow({
  view,
  date,
  projects,
  name,
  busy,
  act,
  selected,
  onSelect,
  onHistory,
}: {
  view: AllocationView;
  date: string;
  projects: Project[];
  name: Names;
  busy: boolean;
  act: Act;
  selected: boolean;
  onSelect: (on: boolean) => void;
  onHistory: () => void;
}) {
  const a = view.allocation;
  const [editor, setEditor] = useState<"edit" | "split" | null>(null);
  const [confirming, setConfirming] = useState(false);
  const draft = a.status === "draft";
  const approve = () => void act(() => api.approveAllocations([a.id])).then(() => setConfirming(false));
  return (
    <li className="border-t border-slate-100 py-2" data-allocation={a.id}>
      <div className="flex flex-wrap items-baseline gap-2">
        {draft && (
          <input
            type="checkbox"
            aria-label={`Select entry ${a.id}`}
            checked={selected}
            onChange={(e) => onSelect(e.target.checked)}
          />
        )}
        <span className="whitespace-nowrap font-mono text-xs text-slate-500">{span(a)}</span>
        <span className="font-medium">{formatDuration(view.observedMs + view.unobservedMs)}</span>
        <span>{a.project !== null ? name(a.project) : "No project"}</span>
        <span className="text-slate-500">·</span>
        <span>{a.category ? CATEGORY_LABEL[a.category] : "No category"}</span>
        <span
          className={`rounded px-1.5 py-0.5 text-xs ${a.status === "approved" ? "bg-emerald-50 text-emerald-800" : "bg-slate-100 text-slate-700"}`}
          data-status={a.status}
        >
          {STATUS[a.status]}
        </span>
        {a.origin === "unobserved_manual" && (
          <span className="rounded bg-amber-50 px-1.5 py-0.5 text-xs text-amber-800">Not observed</span>
        )}
        {a.origin === "suggestion_edited" && <span className="text-xs text-slate-500">(suggestion, edited)</span>}
        {a.origin === "manual" && <span className="text-xs text-slate-500">(chosen by you)</span>}
      </div>
      {a.note && <p className="mt-1 whitespace-pre-wrap text-xs text-slate-600">{a.note}</p>}
      {view.changes.length > 0 && (
        <ul
          className={`mt-1 list-disc pl-5 text-xs ${view.orphaned ? "text-rose-700" : "text-amber-800"}`}
          data-changes
        >
          <li className="-ml-5 list-none font-medium">Changed since you decided (your entry is unchanged):</li>
          {view.changes.map((c, i) => (
            <li key={i}>{changeLabel(c, name)}</li>
          ))}
        </ul>
      )}
      <div className="mt-1 flex flex-wrap gap-2">
        {draft && (
          <>
            <button type="button" className={BUTTON} disabled={busy} onClick={() => setEditor(editor === "edit" ? null : "edit")}>
              Edit
            </button>
            <button type="button" className={BUTTON} disabled={busy} onClick={() => setEditor(editor === "split" ? null : "split")}>
              Split
            </button>
            <button
              type="button"
              className={PRIMARY}
              disabled={busy}
              onClick={() => (view.changes.length > 0 ? setConfirming(true) : approve())}
            >
              Approve
            </button>
            <button
              type="button"
              className={BUTTON}
              disabled={busy}
              title="Its time returns to the suggestions"
              onClick={() => void act(() => api.rejectAllocation(a.id))}
            >
              Reject
            </button>
          </>
        )}
        {!draft && (
          <button
            type="button"
            className={BUTTON}
            disabled={busy}
            title={a.status === "approved" ? "Make it editable again" : "Make it a draft again"}
            onClick={() => void act(() => api.reopenAllocation(a.id))}
          >
            Reopen
          </button>
        )}
        {a.status !== "approved" && (
          <button
            type="button"
            className={BUTTON}
            disabled={busy}
            onClick={() => void act(() => api.deleteAllocation(a.id))}
          >
            {draft ? "Delete" : "Undo rejection"}
          </button>
        )}
        <button type="button" className={BUTTON} onClick={onHistory}>
          History
        </button>
      </div>
      {draft && confirming && view.changes.length > 0 && (
        <ApproveWarning
          changed={[view]}
          total={1}
          name={name}
          busy={busy}
          onConfirm={approve}
          onCancel={() => setConfirming(false)}
        />
      )}
      {editor === "edit" && (
        <EditForm a={a} projects={projects} name={name} busy={busy} act={act} onDone={() => setEditor(null)} />
      )}
      {editor === "split" && <SplitForm a={a} date={date} busy={busy} act={act} onDone={() => setEditor(null)} />}
    </li>
  );
}

// ----- new entries --------------------------------------------------------------------

interface FreePiece {
  key: string;
  slice: Slice;
  label: string;
}

/** Observed time not in any entry: suggestion members, idle and excluded time. */
function freePieces(review: DayReview): FreePiece[] {
  const pieces: FreePiece[] = [
    ...review.suggestions
      .filter((s) => !s.openSession)
      .flatMap((s) =>
        s.members.map((m, i) => ({
          key: `s-${s.suggestionId}-${i}`,
          slice: { source: { kind: "activity" as const, id: m.activityId }, start: m.start, end: m.end },
          label: s.rejected ? "activity (suggestion rejected)" : "activity (suggested)",
        })),
      ),
    ...review.idle.map((i, n) => ({
      key: `i-${n}`,
      slice: { source: { kind: "idle" as const, id: i.idlePeriodId }, start: i.start, end: i.end },
      label: i.reason === "locked" ? "locked (idle)" : "idle",
    })),
    ...review.excluded.map((x, n) => ({
      key: `x-${n}`,
      slice: { source: { kind: "activity" as const, id: x.activityId }, start: x.start, end: x.end },
      label: "excluded application",
    })),
  ];
  return pieces.sort((p, q) => Date.parse(p.slice.start) - Date.parse(q.slice.start));
}

/** `slice` cut to `[from, to)`, or null when nothing is left. */
function clip(slice: Slice, from: string | null, to: string | null): Slice | null {
  const start = from && Date.parse(from) > Date.parse(slice.start) ? from : slice.start;
  const end = to && Date.parse(to) < Date.parse(slice.end) ? to : slice.end;
  return Date.parse(end) > Date.parse(start) ? { ...slice, start, end } : null;
}

const EMPTY: Fields = { project: null, category: null, note: "" };

function NewEntryForm({
  review,
  date,
  projects,
  name,
  busy,
  act,
  onDone,
}: {
  review: DayReview;
  date: string;
  projects: Project[];
  name: Names;
  busy: boolean;
  act: Act;
  onDone: () => void;
}) {
  const pieces = useMemo(() => freePieces(review), [review]);
  const [chosen, setChosen] = useState<Set<string>>(new Set());
  const [from, setFrom] = useState("");
  const [to, setTo] = useState("");
  const [value, setValue] = useState<Fields>(EMPTY);
  const fromAt = from === "" ? null : atLocal(date, from);
  const toAt = to === "" ? null : atLocal(date, to);
  const slices = pieces
    .filter((p) => chosen.has(p.key))
    .map((p) => clip(p.slice, fromAt, toAt))
    .filter((s): s is Slice => s !== null);
  const total = slices.reduce((sum, s) => sum + ms(s), 0);
  const ready = slices.length > 0 && (value.project !== null || value.category !== null);
  return (
    <div className="mt-2 rounded border border-slate-200 bg-slate-50 p-2 text-xs" data-editor="new">
      <p className="text-slate-600">Choose recorded time that is in no entry yet:</p>
      {pieces.length === 0 ? (
        <p className="mt-1 text-slate-500">All recorded time of this day is in an entry.</p>
      ) : (
        <ul className="mt-1 max-h-48 space-y-0.5 overflow-y-auto">
          {pieces.map((p) => (
            <li key={p.key}>
              <label className="flex items-center gap-1">
                <input
                  type="checkbox"
                  checked={chosen.has(p.key)}
                  onChange={(e) => {
                    const next = new Set(chosen);
                    if (e.target.checked) next.add(p.key);
                    else next.delete(p.key);
                    setChosen(next);
                  }}
                />
                <span className="font-mono">
                  {formatTime(p.slice.start)}–{formatTime(p.slice.end)}
                </span>
                <span className="text-slate-500">
                  {p.label} · {formatDuration(ms(p.slice))}
                </span>
              </label>
            </li>
          ))}
        </ul>
      )}
      <div className="mt-2 flex flex-wrap items-center gap-2 text-slate-600">
        Only from
        <input type="time" className="rounded border border-slate-300 px-1" value={from} onChange={(e) => setFrom(e.target.value)} />
        to
        <input type="time" className="rounded border border-slate-300 px-1" value={to} onChange={(e) => setTo(e.target.value)} />
        <span className="text-slate-400">(optional)</span>
        <span className="font-medium">Selected: {formatDuration(total)}</span>
      </div>
      <div className="mt-2">
        <FieldsForm value={value} onChange={setValue} projects={projects} name={name} />
      </div>
      <div className="mt-2 flex gap-2">
        <button
          type="button"
          className={PRIMARY}
          disabled={busy || !ready}
          title={ready ? "Store as a draft entry" : "Choose time and a project or category"}
          onClick={() =>
            void act(() =>
              api.allocateTime(date, slices, value.project, value.category, noteOrNull(value.note)),
            ).then((ok) => ok && onDone())
          }
        >
          Create draft
        </button>
        <button type="button" className={BUTTON} onClick={onDone}>
          Cancel
        </button>
      </div>
    </div>
  );
}

function UnobservedForm({
  date,
  projects,
  name,
  busy,
  act,
  onDone,
}: {
  date: string;
  projects: Project[];
  name: Names;
  busy: boolean;
  act: Act;
  onDone: () => void;
}) {
  const [from, setFrom] = useState("");
  const [to, setTo] = useState("");
  const [value, setValue] = useState<Fields>(EMPTY);
  const start = atLocal(date, from);
  const end = atLocal(date, to);
  const length = start && end ? new Date(end).getTime() - new Date(start).getTime() : 0;
  const ready = length > 0 && (value.project !== null || value.category !== null);
  return (
    <div className="mt-2 rounded border border-amber-200 bg-amber-50/40 p-2 text-xs" data-editor="unobserved">
      <p className="text-slate-600">
        Time the app did not observe, such as a meeting away from the computer. It is never counted as observed time
        and is refused where anything was recorded.
      </p>
      <div className="mt-2 flex flex-wrap items-center gap-2 text-slate-600">
        From
        <input type="time" className="rounded border border-slate-300 px-1" value={from} onChange={(e) => setFrom(e.target.value)} data-field="unobserved-from" />
        to
        <input type="time" className="rounded border border-slate-300 px-1" value={to} onChange={(e) => setTo(e.target.value)} data-field="unobserved-to" />
        {length > 0 && <span className="font-medium">{formatDuration(length)}</span>}
      </div>
      <div className="mt-2">
        <FieldsForm value={value} onChange={setValue} projects={projects} name={name} />
      </div>
      <div className="mt-2 flex gap-2">
        <button
          type="button"
          className={PRIMARY}
          disabled={busy || !ready || !start || !end}
          onClick={() =>
            start &&
            end &&
            void act(() =>
              api.addUnobservedTime(date, start, end, value.project, value.category, noteOrNull(value.note)),
            ).then((ok) => ok && onDone())
          }
        >
          Add as draft
        </button>
        <button type="button" className={BUTTON} onClick={onDone}>
          Cancel
        </button>
      </div>
    </div>
  );
}

// ----- the list -----------------------------------------------------------------------

export function DayReviewEntries({
  review,
  date,
  projects,
  name,
  busy,
  act,
  showRejected,
}: {
  review: DayReview;
  date: string;
  projects: Project[];
  name: Names;
  busy: boolean;
  act: Act;
  showRejected: boolean;
}) {
  const [selected, setSelected] = useState<Set<number>>(new Set());
  const [adding, setAdding] = useState<"time" | "unobserved" | null>(null);
  const [history, setHistory] = useState<number | null>(null);
  const [confirming, setConfirming] = useState(false);

  const all = useMemo(
    () => [...review.allocations].sort((p, q) => startOf(p.allocation) - startOf(q.allocation)),
    [review],
  );
  const visible = all.filter((v) => showRejected || v.allocation.status !== "rejected");
  const observed = visible.filter((v) => v.allocation.origin !== "unobserved_manual");
  const unobserved = visible.filter((v) => v.allocation.origin === "unobserved_manual");
  const drafts = all.filter((v) => v.allocation.status === "draft");
  const counted = (list: AllocationView[]) => list.filter((v) => v.allocation.status !== "rejected");
  const approvedObserved = counted(observed)
    .filter((v) => v.allocation.status === "approved")
    .reduce((s, v) => s + v.observedMs, 0);
  const draftObserved = counted(observed)
    .filter((v) => v.allocation.status === "draft")
    .reduce((s, v) => s + v.observedMs, 0);
  const unobservedTotal = counted(unobserved).reduce((s, v) => s + v.unobservedMs, 0);

  // Forget selections of entries that are gone or no longer drafts.
  useEffect(() => {
    const ids = new Set(drafts.map((v) => v.allocation.id));
    setSelected((prev) => {
      const next = new Set([...prev].filter((id) => ids.has(id)));
      return next.size === prev.size ? prev : next;
    });
  }, [drafts]);

  const chosen = all.filter((v) => selected.has(v.allocation.id)).map((v) => v.allocation);
  // A new selection asks again.
  useEffect(() => setConfirming(false), [selected]);
  const changedChosen = all.filter((v) => selected.has(v.allocation.id) && v.changes.length > 0);
  const approveSelected = () =>
    void act(() => api.approveAllocations([...selected])).then((ok) => {
      setConfirming(false);
      if (ok) setSelected(new Set());
    });
  const mergeable = chosen.length >= 2 && chosen.every((a) => a.unobserved === null);
  const historyOf = all.find((v) => v.allocation.id === history)?.allocation ?? null;

  const select = (id: number, on: boolean) => {
    const next = new Set(selected);
    if (on) next.add(id);
    else next.delete(id);
    setSelected(next);
  };
  const row = (v: AllocationView) => (
    <EntryRow
      key={v.allocation.id}
      view={v}
      date={date}
      projects={projects}
      name={name}
      busy={busy}
      act={act}
      selected={selected.has(v.allocation.id)}
      onSelect={(on) => select(v.allocation.id, on)}
      onHistory={() => setHistory(v.allocation.id)}
    />
  );

  return (
    <section data-entries>
      <h3 className="mt-4 text-sm font-semibold">Your entries ({observed.length + unobserved.length})</h3>
      <p className="mt-1 text-xs text-slate-500">
        Observed time in entries: {formatDuration(approvedObserved)} approved, {formatDuration(draftObserved)} draft.
        Nothing is approved without you.
      </p>
      <div className="mt-2 flex flex-wrap items-center gap-2 text-xs">
        <button type="button" className={BUTTON} disabled={busy} onClick={() => setAdding(adding === "time" ? null : "time")}>
          New entry from recorded time
        </button>
        <button
          type="button"
          className={BUTTON}
          disabled={busy}
          onClick={() => setAdding(adding === "unobserved" ? null : "unobserved")}
        >
          Add time not observed
        </button>
        {drafts.length > 0 && (
          <>
            <span className="ml-2 text-slate-500">
              {selected.size} of {drafts.length} drafts selected
            </span>
            <button
              type="button"
              className={BUTTON}
              onClick={() =>
                setSelected(selected.size === drafts.length ? new Set() : new Set(drafts.map((v) => v.allocation.id)))
              }
            >
              {selected.size === drafts.length ? "Select none" : "Select all drafts"}
            </button>
            <button
              type="button"
              className={PRIMARY}
              disabled={busy || selected.size === 0}
              title="All of them or none"
              onClick={() => (changedChosen.length > 0 ? setConfirming(true) : approveSelected())}
            >
              Approve selected
            </button>
            <button
              type="button"
              className={BUTTON}
              disabled={busy || !mergeable}
              title={
                mergeable
                  ? `Merge into the earliest selected entry (#${chosen[0].id})`
                  : "Select two or more drafts of observed time"
              }
              onClick={() =>
                void act(() =>
                  api.mergeAllocations(
                    chosen[0].id,
                    chosen.slice(1).map((a) => a.id),
                  ),
                ).then((ok) => ok && setSelected(new Set()))
              }
            >
              Merge selected
            </button>
          </>
        )}
      </div>
      {confirming && changedChosen.length > 0 && (
        <ApproveWarning
          changed={changedChosen}
          total={selected.size}
          name={name}
          busy={busy}
          onConfirm={approveSelected}
          onCancel={() => setConfirming(false)}
        />
      )}
      {adding === "time" && (
        <NewEntryForm
          review={review}
          date={date}
          projects={projects}
          name={name}
          busy={busy}
          act={act}
          onDone={() => setAdding(null)}
        />
      )}
      {adding === "unobserved" && (
        <UnobservedForm date={date} projects={projects} name={name} busy={busy} act={act} onDone={() => setAdding(null)} />
      )}

      {observed.length === 0 && <p className="mt-2 text-xs text-slate-500">No entries of observed time yet.</p>}
      <ul className="mt-1">{observed.map(row)}</ul>

      <h4 className="mt-4 text-sm font-semibold" data-unobserved-total={unobservedTotal}>
        Added, not observed ({formatDuration(unobservedTotal)})
      </h4>
      <p className="text-xs text-slate-500">
        Time you added that the app did not record. Always totalled apart from observed time.
      </p>
      {unobserved.length === 0 && <p className="mt-1 text-xs text-slate-500">None.</p>}
      <ul className="mt-1">{unobserved.map(row)}</ul>

      {historyOf && <HistoryDrawer a={historyOf} name={name} onClose={() => setHistory(null)} />}
    </section>
  );
}

