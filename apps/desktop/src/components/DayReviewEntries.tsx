// Your entries in the day review (ADR-0018, Stage 9.6; UI Stage U5): edit a draft's
// project, category and note, split and merge drafts, approve (one or several, all or
// nothing), reject and reopen, make entries from chosen activity or idle time, and add
// time that was not observed. Every change is validated by the backend in one
// transaction and written to the entry's history, shown here as readable differences.
// Time that was not observed is always listed and totalled apart from observed time.
// Approving an entry that changed since you decided asks first (ADR-0019, Stage 10.5),
// because approved entries are what the JSON export carries.
import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import {
  Check,
  CircleSlash,
  Clock,
  History,
  Merge,
  Pencil,
  Plus,
  RotateCcw,
  Scissors,
  Search,
  Ticket,
  Trash2,
  Undo2,
  X,
} from "lucide-react";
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
  type WorklogMark,
} from "../api";
import { CATEGORY_LABEL } from "../lib/categories";
import { formatDuration, formatLongDate, formatTime } from "../lib/format";
import { changeLabel, type Names } from "../lib/reviewLabels";
import {
  Badge,
  Button,
  Checkbox,
  ConfirmDialog,
  Dialog,
  Drawer,
  EmptyState,
  Field,
  Input,
  Menu,
  NativeSelect,
  SegmentedControl,
  Spinner,
  Textarea,
  cx,
  useToast,
  type MenuItem,
} from "../ui";
import { sentence } from "./LogToJiraPosting";
import { ReviewSection } from "./ReviewSection";
import { plural } from "./sources/SourceParts";

const MAX_NOTE = 2000;
const CATEGORIES = Object.keys(CATEGORY_LABEL) as ActivityCategory[];
const STATUS = { draft: "Draft", approved: "Approved", rejected: "Rejected" } as const;

/**
 * Runs a change and reloads; resolves to whether it was stored (forms stay open
 * otherwise). `success` is shown as a short confirmation when it was.
 */
export type Act = (change: () => Promise<unknown>, success?: string) => Promise<boolean>;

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

// ----- shared bits --------------------------------------------------------------------

/** An inline editor under an entry or the section toolbar. */
function EditorPanel({
  title,
  tone = "neutral",
  children,
  footer,
  ...rest
}: {
  title: ReactNode;
  tone?: "neutral" | "warn";
  children: ReactNode;
  footer: ReactNode;
} & Record<`data-${string}`, unknown>) {
  return (
    <div
      className={cx(
        "mt-3 rounded-lg border p-4",
        tone === "warn" ? "border-warn/30 bg-warn-soft" : "border-subtle bg-surface-2/60",
      )}
      {...rest}
    >
      <p className="mb-3 text-sm font-semibold text-fg">{title}</p>
      {children}
      <div className="mt-4 flex justify-end gap-2">{footer}</div>
    </div>
  );
}

function TimeRangeChoice({
  label,
  checked,
  onChange,
  slice,
  detail,
}: {
  label?: string;
  checked: boolean;
  onChange: (on: boolean) => void;
  slice: { start: string; end: string };
  detail: string;
}) {
  return (
    <Checkbox
      checked={checked}
      onChange={(e) => onChange(e.target.checked)}
      aria-label={label}
      label={
        <span className="inline-flex flex-wrap items-baseline gap-x-2">
          <span className="font-medium tabular-nums">
            {formatTime(slice.start)}–{formatTime(slice.end)}
          </span>
          <span className="text-sm text-muted">{detail}</span>
        </span>
      }
    />
  );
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
    <div className="grid gap-3 sm:grid-cols-2">
      <Field label="Project">
        <NativeSelect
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
        </NativeSelect>
      </Field>
      <Field label="Category">
        <NativeSelect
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
        </NativeSelect>
      </Field>
      <Field label="Note" trailing={`${value.note.length}/${MAX_NOTE}`} className="sm:col-span-2">
        <Textarea
          rows={2}
          maxLength={MAX_NOTE}
          value={value.note}
          onChange={(e) => onChange({ ...value, note: e.target.value })}
          data-field="note"
        />
      </Field>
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
    <EditorPanel
      title="Edit entry"
      data-editor="edit"
      footer={
        <>
          <Button size="sm" variant="ghost" onClick={onDone}>
            Cancel
          </Button>
          <Button
            size="sm"
            variant="primary"
            disabled={busy}
            onClick={() =>
              void act(
                () => api.editAllocation(a.id, value.project, value.category, noteOrNull(value.note)),
                "Entry saved",
              ).then((ok) => ok && onDone())
            }
          >
            Save
          </Button>
        </>
      }
    >
      <FieldsForm value={value} onChange={setValue} projects={projects} name={name} />
    </EditorPanel>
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
    void act(() => api.splitAllocation(a.id, split), "Entry split in two").then((ok) => ok && onDone());
  };
  return (
    <EditorPanel
      title="Split entry"
      data-editor="split"
      footer={
        <>
          <Button size="sm" variant="ghost" onClick={onDone}>
            Cancel
          </Button>
          <Button size="sm" variant="primary" icon={<Scissors size={14} />} disabled={busy || !ready} onClick={submit}>
            Split
          </Button>
        </>
      }
    >
      {!unobserved && (
        <div className="mb-3">
          <SegmentedControl
            size="sm"
            label="How to split"
            value={mode}
            onChange={setMode}
            options={[
              { value: "at", label: "At a time" },
              { value: "slices", label: "By chosen ranges" },
            ]}
          />
        </div>
      )}
      {mode === "at" ? (
        <Field label="Time after which it moves to a new entry" hint={`Within ${span(a)}.`}>
          <Input type="time" className="w-36" value={time} onChange={(e) => setTime(e.target.value)} data-field="split-at" />
        </Field>
      ) : (
        <div>
          <p className="mb-2 text-sm text-muted">Ranges that move to a new entry:</p>
          <ul className="space-y-1.5">
            {a.slices.map((s, i) => (
              <li key={i}>
                <TimeRangeChoice
                  checked={chosen.has(i)}
                  onChange={(on) => {
                    const next = new Set(chosen);
                    if (on) next.add(i);
                    else next.delete(i);
                    setChosen(next);
                  }}
                  slice={s}
                  detail={`${s.source.kind === "idle" ? "idle" : "activity"} · ${formatDuration(ms(s))}`}
                />
              </li>
            ))}
          </ul>
        </div>
      )}
      <p className="mt-3 text-sm text-muted">Both parts keep the project, category and note.</p>
    </EditorPanel>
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

function HistoryDrawer({ a, name, onClose }: { a: Allocation | null; name: Names; onClose: () => void }) {
  const [events, setEvents] = useState<AllocationEvent[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const id = a?.id;
  const updatedAt = a?.updatedAt;
  useEffect(() => {
    if (id === undefined) return;
    let live = true;
    setEvents(null);
    setError(null);
    api
      .allocationHistory(id)
      .then((list) => live && setEvents(list))
      .catch((err) => live && setError(errorMessage(err)));
    return () => {
      live = false;
    };
  }, [id, updatedAt]);
  return (
    <Drawer
      open={a !== null}
      onOpenChange={(open) => !open && onClose()}
      title={a ? `History of entry #${a.id}` : "History"}
      description="Every change, oldest first. The log is append-only; it holds times, ids and codes, never window titles."
    >
      <div data-history={a?.id}>
        {error && <p className="text-sm text-danger-text">{error}</p>}
        {events === null && !error && <Spinner label="Loading…" />}
        <ol className="relative space-y-3 border-l border-subtle pl-5">
          {a &&
            (events ?? []).map((e) => {
              const lines = describeEvent(e, a.id, name);
              return (
                <li key={e.id} className="relative" data-action={e.action}>
                  <span
                    className="absolute top-1.5 -left-[25px] size-2.5 rounded-full border-2 border-surface bg-accent"
                    aria-hidden
                  />
                  <div className="flex flex-wrap items-baseline justify-between gap-2">
                    <span className="font-semibold text-fg">{ACTION[e.action] ?? e.action}</span>
                    <span className="text-xs text-muted">{new Date(e.at).toLocaleString()}</span>
                  </div>
                  {lines.length > 0 ? (
                    <ul className="mt-1 space-y-0.5 text-sm text-muted">
                      {lines.map((l, i) => (
                        <li key={i}>{l}</li>
                      ))}
                    </ul>
                  ) : (
                    e.action !== "approve" &&
                    e.action !== "reopen" && <p className="mt-1 text-sm text-muted">No field changed.</p>
                  )}
                </li>
              );
            })}
        </ol>
      </div>
    </Drawer>
  );
}

// ----- approving changed entries ------------------------------------------------------

/**
 * Asks before approving entries that changed since you decided. Lists the changes in the
 * entry list's own words; only "Approve anyway" approves.
 */
function ApproveWarning({
  open,
  changed,
  total,
  name,
  busy,
  onConfirm,
  onCancel,
}: {
  open: boolean;
  changed: AllocationView[];
  total: number;
  name: Names;
  busy: boolean;
  onConfirm: () => void;
  onCancel: () => void;
}) {
  const one = total === 1;
  return (
    <Dialog
      open={open}
      onOpenChange={(o) => !o && onCancel()}
      title={one ? "This entry changed since you decided" : `${changed.length} of the ${total} entries changed since you decided`}
      description={`Approving keeps ${one ? "the entry" : "these entries"} as ${one ? "it is" : "they are"}, and approved entries are what the JSON export contains.`}
      footer={
        <>
          <Button onClick={onCancel}>Cancel</Button>
          <Button variant="primary" icon={<Check size={16} />} loading={busy} onClick={onConfirm}>
            Approve anyway
          </Button>
        </>
      }
    >
      <ul className="space-y-3 text-sm" role="alert" data-approve-warning>
        {changed.map((v) => (
          <li key={v.allocation.id} className="rounded-lg border border-warn/30 bg-warn-soft p-3">
            {total > 1 && (
              <p className="mb-1 font-medium text-fg tabular-nums">
                #{v.allocation.id} · {span(v.allocation)}
              </p>
            )}
            <ul className="list-disc space-y-0.5 pl-5 text-warn">
              {v.changes.map((c, i) => (
                <li key={i}>{changeLabel(c, name)}</li>
              ))}
            </ul>
          </li>
        ))}
      </ul>
    </Dialog>
  );
}

// ----- one entry ----------------------------------------------------------------------

/** What the last check or removal of a worklog said, until its entry is logged anew. */
interface MarkNote {
  worklogId: number;
  text: string;
  refused: boolean;
}

/**
 * Where an entry is logged in Jira, with the way to remove that worklog and the check for one
 * that was not confirmed. Without a mark it only shows what a removal left to say.
 */
function LoggedMark({
  mark,
  others,
  reload,
  onSettled,
}: {
  mark: WorklogMark | undefined;
  others: Allocation[];
  reload: () => Promise<void>;
  /** The buttons used are gone, so focus needs another place. */
  onSettled: () => void;
}) {
  const toast = useToast();
  const [checking, setChecking] = useState(false);
  const [asking, setAsking] = useState<WorklogMark | null>(null);
  const [note, setNote] = useState<MarkNote | null>(null);
  const settled = useRef(false);

  async function check({ worklogId, ticketKey }: WorklogMark) {
    setChecking(true);
    setNote(null);
    try {
      const { state, message } = await api.checkWorklog(worklogId);
      if (message && state !== "failed") setNote({ worklogId, text: message, refused: false });
      if (state === "posted") toast.success(`The worklog is on ${ticketKey}`);
      if (state === "failed") toast.success("The worklog is not in Jira; you can log it again");
      if (state === "removed") toast.success(`The worklog is gone from ${ticketKey}; you can log it again`);
      await reload();
      if (state !== "unknown") onSettled();
    } catch (e) {
      setNote({ worklogId, text: errorMessage(e), refused: true });
    } finally {
      setChecking(false);
    }
  }

  async function remove({ worklogId, ticketKey }: WorklogMark) {
    setNote(null);
    try {
      const { state, message } = await api.removeWorklog(worklogId);
      if (message) setNote({ worklogId, text: message, refused: false });
      if (state === "removed" && !message) toast.success(`Worklog removed from ${ticketKey}; you can log it again`);
      settled.current = true;
    } catch (e) {
      setNote({ worklogId, text: errorMessage(e), refused: true });
    }
  }

  // After the dialog has closed, as the mark and its button may go with the reload.
  async function closed() {
    setAsking(null);
    if (!settled.current) return;
    settled.current = false;
    await reload();
    onSettled();
  }

  const shown = note && (!mark || mark.worklogId === note.worklogId) ? note : null;
  if (!mark && !shown && !asking) return null;
  return (
    <div className="mt-2 flex flex-wrap items-center gap-x-2 gap-y-1 text-sm text-muted" data-logged-to={mark?.ticketKey}>
      {mark && (
        <>
          <Badge tone={mark.confirmed ? "info" : "warn"} icon={<Ticket size={11} />}>
            {mark.confirmed
              ? `Logged to ${mark.ticketKey}`
              : mark.removing
                ? `Perhaps removed from ${mark.ticketKey}`
                : `Perhaps logged to ${mark.ticketKey}`}
          </Badge>
          {mark.changed && <span className="text-warn">Changed since it was logged to Jira</span>}
          {mark.confirmed ? (
            <Button
              size="sm"
              variant="ghost"
              icon={<Trash2 size={14} />}
              aria-label={`Remove from Jira… (worklog on ${mark.ticketKey})`}
              onClick={() => setAsking(mark)}
            >
              Remove from Jira…
            </Button>
          ) : (
            <>
              {!shown && <span>{mark.removing ? "Jira did not confirm the removal." : "Jira did not confirm it."}</span>}
              <Button
                size="sm"
                variant="ghost"
                icon={<Search size={14} />}
                loading={checking}
                disabled={checking}
                onClick={() => void check(mark)}
              >
                Check in Jira
              </Button>
            </>
          )}
        </>
      )}
      {shown && (
        <span role={shown.refused ? "alert" : "status"} className={cx("basis-full", shown.refused && "text-danger-text")}>
          {shown.refused && mark?.confirmed && "Not removed. "}
          {sentence(shown.text)}
        </span>
      )}
      {asking && <ConfirmRemoval mark={asking} others={others} onConfirm={() => remove(asking)} onClose={() => void closed()} />}
    </div>
  );
}

function ConfirmRemoval({
  mark,
  others,
  onConfirm,
  onClose,
}: {
  mark: WorklogMark;
  others: Allocation[];
  onConfirm: () => Promise<void>;
  onClose: () => void;
}) {
  // Split or deleted since the worklog was posted.
  const missing = Math.max(0, mark.entryCount - 1 - others.length);
  const facts = [
    ["Ticket", mark.ticketKey],
    ["Date", formatLongDate(mark.date)],
    ["Time", formatDuration(mark.seconds * 1000)],
    ["Jira site", mark.site],
  ];
  return (
    <ConfirmDialog
      open
      onOpenChange={(open) => !open && onClose()}
      title="Remove this worklog from Jira?"
      confirmLabel="Remove worklog"
      danger
      onConfirm={onConfirm}
    >
      <div className="space-y-3" data-confirm-removal>
        <dl className="grid grid-cols-[auto_1fr] gap-x-4 gap-y-1">
          {facts.map(([label, value]) => (
            <div key={label} className="contents">
              <dt>{label}</dt>
              <dd className="min-w-0 font-semibold break-words text-fg tabular-nums">{value}</dd>
            </div>
          ))}
        </dl>
        {others.length > 0 && (
          <div>
            <p>
              This worklog also holds {plural(others.length, "other entry", "other entries")}, so{" "}
              {others.length === 1 ? "its" : "their"} time is removed from Jira too:
            </p>
            <ul className="mt-1 list-disc space-y-0.5 pl-5 text-sm">
              {others.map((a) => (
                <li key={a.id} className="break-words">
                  <span className="tabular-nums">{span(a)}</span>
                  {a.note ? `: ${a.note}` : a.category ? `: ${CATEGORY_LABEL[a.category]}` : ""}
                </li>
              ))}
            </ul>
          </div>
        )}
        {missing > 0 && (
          <p>
            It also holds the time of {plural(missing, "entry", "entries")} you split, merged or deleted since.
          </p>
        )}
        <p>
          <strong className="text-fg">This cannot be undone.</strong> The worklog goes with its comment and any change made
          to it in Jira. Jira emails nobody and adjusts the remaining estimate itself.
        </p>
        <p>Your entries stay as they are, and you can log them again.</p>
      </div>
    </ConfirmDialog>
  );
}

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
  mark,
  others,
  onChecked,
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
  mark: WorklogMark | undefined;
  /** The other entries of its worklog. */
  others: Allocation[];
  onChecked: () => Promise<void>;
}) {
  const a = view.allocation;
  const item = useRef<HTMLLIElement>(null);
  const [editor, setEditor] = useState<"edit" | "split" | null>(null);
  const [confirming, setConfirming] = useState(false);
  const draft = a.status === "draft";
  const approve = () =>
    void act(() => api.approveAllocations([a.id]), "Entry approved").then(() => setConfirming(false));

  const menu: (MenuItem | null)[] = [
    ...(draft
      ? [
          { label: "Split…", icon: <Scissors size={14} />, disabled: busy, onSelect: () => setEditor("split") },
        ]
      : []),
    { label: "History", icon: <History size={14} />, onSelect: onHistory },
    null,
    ...(draft
      ? [
          {
            label: "Reject",
            icon: <CircleSlash size={14} />,
            disabled: busy,
            onSelect: () =>
              void act(() => api.rejectAllocation(a.id), "Entry rejected; its time returns to the suggestions"),
          },
        ]
      : [
          {
            label: "Reopen",
            icon: <RotateCcw size={14} />,
            disabled: busy,
            onSelect: () => void act(() => api.reopenAllocation(a.id), "Entry reopened as a draft"),
          },
        ]),
    ...(a.status !== "approved"
      ? [
          {
            label: draft ? "Delete draft" : "Undo rejection",
            icon: draft ? <Trash2 size={14} /> : <Undo2 size={14} />,
            danger: draft,
            disabled: busy,
            onSelect: () =>
              void act(() => api.deleteAllocation(a.id), draft ? "Draft deleted" : "Rejection undone"),
          },
        ]
      : []),
  ];

  return (
    <li
      ref={item}
      tabIndex={-1}
      className={cx(
        "rounded-lg border bg-surface px-4 py-3 focus:outline-none focus-visible:ring-2 focus-visible:ring-accent",
        selected ? "border-accent" : view.changes.length > 0 ? "border-warn/40" : "border-subtle",
        a.status === "rejected" && "opacity-60",
      )}
      data-allocation={a.id}
    >
      <div className="flex items-start gap-3">
        {draft && (
          <Checkbox
            className="mt-1"
            aria-label={`Select entry ${a.id}`}
            checked={selected}
            onChange={(e) => onSelect(e.target.checked)}
          />
        )}
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-baseline gap-x-2">
            <span className="font-semibold text-fg tabular-nums">{formatDuration(view.observedMs + view.unobservedMs)}</span>
            <span className="text-sm text-muted tabular-nums">{span(a)}</span>
          </div>
          <div className="mt-0.5 flex flex-wrap items-center gap-x-2 gap-y-1">
            <span className={cx("font-medium", a.project !== null ? "text-fg" : "text-muted")}>
              {a.project !== null ? name(a.project) : "No project"}
            </span>
            <span className="text-faint">·</span>
            <span className="text-muted">{a.category ? CATEGORY_LABEL[a.category] : "No category"}</span>
            <Badge
              tone={a.status === "approved" ? "success" : a.status === "rejected" ? "neutral" : "accent"}
              icon={a.status === "approved" ? <Check size={11} /> : undefined}
              data-status={a.status}
            >
              {STATUS[a.status]}
            </Badge>
            {a.origin === "unobserved_manual" && (
              <Badge tone="warn" icon={<Clock size={11} />}>
                Not observed
              </Badge>
            )}
            {a.origin === "suggestion_edited" && <span className="text-xs text-muted">suggestion, edited</span>}
            {a.origin === "manual" && <span className="text-xs text-muted">chosen by you</span>}
          </div>
          {a.note && <p className="mt-1.5 text-sm whitespace-pre-wrap text-muted">{a.note}</p>}
          <LoggedMark mark={mark} others={others} reload={onChecked} onSettled={() => item.current?.focus()} />
        </div>
        <div className="flex shrink-0 items-center gap-1">
          {draft && (
            <>
              <Button
                size="sm"
                variant="ghost"
                icon={<Pencil size={14} />}
                disabled={busy}
                aria-expanded={editor === "edit"}
                onClick={() => setEditor(editor === "edit" ? null : "edit")}
              >
                Edit
              </Button>
              <Button
                size="sm"
                variant="primary"
                icon={<Check size={14} />}
                disabled={busy}
                onClick={() => (view.changes.length > 0 ? setConfirming(true) : approve())}
              >
                Approve
              </Button>
            </>
          )}
          <Menu items={menu} label={`More actions for entry ${a.id}`} />
        </div>
      </div>
      {view.changes.length > 0 && (
        <div
          className={cx(
            "mt-3 rounded-md px-3 py-2 text-sm",
            view.orphaned ? "bg-danger-soft text-danger-text" : "bg-warn-soft text-warn",
          )}
          data-changes
        >
          <p className="font-medium">Changed since you decided (your entry is unchanged):</p>
          <ul className="mt-1 list-disc space-y-0.5 pl-5">
            {view.changes.map((c, i) => (
              <li key={i}>{changeLabel(c, name)}</li>
            ))}
          </ul>
        </div>
      )}
      {draft && (
        <ApproveWarning
          open={confirming && view.changes.length > 0}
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
    <EditorPanel
      title="New entry from recorded time"
      data-editor="new"
      footer={
        <>
          <Button size="sm" variant="ghost" onClick={onDone}>
            Cancel
          </Button>
          <Button
            size="sm"
            variant="primary"
            disabled={busy || !ready}
            title={ready ? "Store as a draft entry" : "Choose time and a project or category"}
            onClick={() =>
              void act(
                () => api.allocateTime(date, slices, value.project, value.category, noteOrNull(value.note)),
                "Draft entry created",
              ).then((ok) => ok && onDone())
            }
          >
            Create draft
          </Button>
        </>
      }
    >
      <p className="mb-2 text-sm text-muted">Choose recorded time that is in no entry yet:</p>
      {pieces.length === 0 ? (
        <p className="text-sm text-muted">All recorded time of this day is in an entry.</p>
      ) : (
        <ul className="max-h-52 space-y-1.5 overflow-y-auto rounded-md border border-subtle bg-surface p-3">
          {pieces.map((p) => (
            <li key={p.key}>
              <TimeRangeChoice
                checked={chosen.has(p.key)}
                onChange={(on) => {
                  const next = new Set(chosen);
                  if (on) next.add(p.key);
                  else next.delete(p.key);
                  setChosen(next);
                }}
                slice={p.slice}
                detail={`${p.label} · ${formatDuration(ms(p.slice))}`}
              />
            </li>
          ))}
        </ul>
      )}
      <div className="mt-3 flex flex-wrap items-end gap-3">
        <Field label="Only from" hint="Optional">
          <Input type="time" className="w-32" value={from} onChange={(e) => setFrom(e.target.value)} />
        </Field>
        <Field label="to">
          <Input type="time" className="w-32" value={to} onChange={(e) => setTo(e.target.value)} />
        </Field>
        <p className="mb-6 ml-auto text-sm">
          Selected: <span className="font-semibold tabular-nums">{formatDuration(total)}</span>
        </p>
      </div>
      <div className="mt-3">
        <FieldsForm value={value} onChange={setValue} projects={projects} name={name} />
      </div>
    </EditorPanel>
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
    <EditorPanel
      title="Add time not observed"
      tone="warn"
      data-editor="unobserved"
      footer={
        <>
          <Button size="sm" variant="ghost" onClick={onDone}>
            Cancel
          </Button>
          <Button
            size="sm"
            variant="primary"
            disabled={busy || !ready || !start || !end}
            onClick={() =>
              start &&
              end &&
              void act(
                () => api.addUnobservedTime(date, start, end, value.project, value.category, noteOrNull(value.note)),
                "Time added as a draft",
              ).then((ok) => ok && onDone())
            }
          >
            Add as draft
          </Button>
        </>
      }
    >
      <p className="text-sm text-muted">
        Time the app did not observe, such as a meeting away from the computer. It is never counted as observed time
        and is refused where anything was recorded.
      </p>
      <div className="mt-3 flex flex-wrap items-end gap-3">
        <Field label="From">
          <Input type="time" className="w-32" value={from} onChange={(e) => setFrom(e.target.value)} data-field="unobserved-from" />
        </Field>
        <Field label="To">
          <Input type="time" className="w-32" value={to} onChange={(e) => setTo(e.target.value)} data-field="unobserved-to" />
        </Field>
        {length > 0 && <p className="mb-2 text-sm font-semibold tabular-nums">{formatDuration(length)}</p>}
      </div>
      <div className="mt-3">
        <FieldsForm value={value} onChange={setValue} projects={projects} name={name} />
      </div>
    </EditorPanel>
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
  onError,
}: {
  review: DayReview;
  date: string;
  projects: Project[];
  name: Names;
  busy: boolean;
  act: Act;
  showRejected: boolean;
  onError: (message: string) => void;
}) {
  const [selected, setSelected] = useState<Set<number>>(new Set());
  const [adding, setAdding] = useState<"time" | "unobserved" | null>(null);
  const [history, setHistory] = useState<number | null>(null);
  const [confirming, setConfirming] = useState(false);

  const all = useMemo(
    () => [...review.allocations].sort((p, q) => startOf(p.allocation) - startOf(q.allocation)),
    [review],
  );

  const [marks, setMarks] = useState<WorklogMark[]>([]);
  const asked = useRef(0);
  const loadMarks = useCallback(async () => {
    const mine = ++asked.current;
    try {
      const found = await api.getWorklogMarks(review.allocations.map((v) => v.allocation.id));
      if (asked.current === mine) setMarks(found);
    } catch (e) {
      onError(errorMessage(e));
    }
  }, [review, onError]);
  useEffect(() => void loadMarks(), [loadMarks]);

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
    void act(
      () => api.approveAllocations([...selected]),
      selected.size === 1 ? "Entry approved" : `${selected.size} entries approved`,
    ).then((ok) => {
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
  const othersOf = (id: number) => {
    const worklogId = marks.find((m) => m.entryId === id)?.worklogId;
    const ids = marks.filter((m) => m.worklogId === worklogId && m.entryId !== id).map((m) => m.entryId);
    return all.map((v) => v.allocation).filter((a) => ids.includes(a.id));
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
      mark={marks.find((m) => m.entryId === v.allocation.id)}
      others={othersOf(v.allocation.id)}
      onChecked={loadMarks}
    />
  );

  return (
    <ReviewSection
      title="Your entries"
      count={observed.length + unobserved.length}
      data-entries
      actions={
        <>
          <Button
            size="sm"
            icon={<Plus size={14} />}
            disabled={busy}
            aria-expanded={adding === "time"}
            onClick={() => setAdding(adding === "time" ? null : "time")}
          >
            From recorded time
          </Button>
          <Button
            size="sm"
            icon={<Clock size={14} />}
            disabled={busy}
            aria-expanded={adding === "unobserved"}
            onClick={() => setAdding(adding === "unobserved" ? null : "unobserved")}
          >
            Add time not observed
          </Button>
        </>
      }
    >
      <p className="-mt-1 mb-3 text-sm text-muted">
        Observed time in entries: <span className="font-medium text-fg tabular-nums">{formatDuration(approvedObserved)}</span>{" "}
        approved, <span className="font-medium text-fg tabular-nums">{formatDuration(draftObserved)}</span> draft. Nothing
        is approved without you.
      </p>
      {drafts.length > 0 && (
        <div className="mb-3 flex items-center gap-2 text-sm">
          <Checkbox
            label={`Select all drafts (${drafts.length})`}
            checked={selected.size === drafts.length && drafts.length > 0}
            onChange={() =>
              setSelected(selected.size === drafts.length ? new Set() : new Set(drafts.map((v) => v.allocation.id)))
            }
          />
        </div>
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

      {observed.length === 0 ? (
        <EmptyState className="mt-3 py-6" title="No entries of observed time yet">
          Accept a suggestion or make an entry from recorded time.
        </EmptyState>
      ) : (
        <ul className="mt-3 space-y-2">{observed.map(row)}</ul>
      )}

      <div className="mt-6">
        <h3 className="text-base font-semibold text-fg" data-unobserved-total={unobservedTotal}>
          Added, not observed <span className="font-normal text-muted tabular-nums">({formatDuration(unobservedTotal)})</span>
        </h3>
        <p className="text-sm text-muted">Time you added that the app did not record. Always totalled apart from observed time.</p>
        {unobserved.length === 0 ? (
          <p className="mt-2 text-sm text-faint">None.</p>
        ) : (
          <ul className="mt-2 space-y-2">{unobserved.map(row)}</ul>
        )}
      </div>

      {selected.size > 0 && (
        <div
          className="sticky bottom-4 z-20 mt-4 flex flex-wrap items-center gap-2 rounded-card border border-subtle bg-surface px-4 py-3 shadow-pop"
          role="region"
          aria-label="Selected drafts"
        >
          <span className="text-sm font-medium">
            {selected.size} of {drafts.length} drafts selected
          </span>
          <Button size="sm" variant="ghost" icon={<X size={14} />} onClick={() => setSelected(new Set())}>
            Clear
          </Button>
          <div className="ml-auto flex items-center gap-2">
            <Button
              size="sm"
              icon={<Merge size={14} />}
              disabled={busy || !mergeable}
              title={
                mergeable
                  ? `Merge into the earliest selected entry (#${chosen[0].id})`
                  : "Select two or more drafts of observed time"
              }
              onClick={() =>
                void act(
                  () =>
                    api.mergeAllocations(
                      chosen[0].id,
                      chosen.slice(1).map((a) => a.id),
                    ),
                  "Entries merged",
                ).then((ok) => ok && setSelected(new Set()))
              }
            >
              Merge
            </Button>
            <Button
              size="sm"
              variant="primary"
              icon={<Check size={14} />}
              disabled={busy}
              title="All of them or none"
              onClick={() => (changedChosen.length > 0 ? setConfirming(true) : approveSelected())}
            >
              Approve selected
            </Button>
          </div>
        </div>
      )}
      <ApproveWarning
        open={confirming && changedChosen.length > 0}
        changed={changedChosen}
        total={selected.size}
        name={name}
        busy={busy}
        onConfirm={approveSelected}
        onCancel={() => setConfirming(false)}
      />

      <HistoryDrawer a={historyOf} name={name} onClose={() => setHistory(null)} />
    </ReviewSection>
  );
}
