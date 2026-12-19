// The review step of Log to Jira: entries without a ticket first, then one row per ticket
// per day. You change the ticket and the comment or untick a row; the time changes only on
// the Review page. Times come from the app and are only added up here.
import { useEffect, useRef, type ReactNode } from "react";
import type { DayTotals, DraftEntry, DraftRow, DraftWarning, PreparedDraft, UnmatchedEntry, WorklogDraft } from "../api";
import { CATEGORY_LABEL } from "../lib/categories";
import { formatDuration, formatLongDate } from "../lib/format";
import { Badge, Banner, Checkbox, Disclosure, Textarea, cx, type Tone } from "../ui";
import { plural } from "./sources/SourceParts";
import { TicketPicker } from "./TicketPicker";

const MAX_COMMENT = 1000;

/** What you changed, by row. */
export interface Edits {
  comments: Record<string, string>;
  ticked: Record<string, boolean>;
}

/** There is one row per ticket per day. */
export function rowKey(row: Pick<DraftRow, "date" | "ticketKey">): string {
  return `${row.date}|${row.ticketKey}`;
}

/** Low confidence starts unticked; under a minute is never posted. */
function isTicked(row: DraftRow, ticked: Edits["ticked"]): boolean {
  return row.canPost && (ticked[rowKey(row)] ?? row.confidence !== "low");
}

/** Approved time beside what the ticked rows would post, for all days or one. */
export function totals(draft: WorklogDraft, ticked: Edits["ticked"], day?: string) {
  const days = draft.days.filter((d) => !day || d.date === day);
  const rows = draft.rows.filter((r) => (!day || r.date === day) && isTicked(r, ticked));
  return {
    approvedMs: days.reduce((n, d) => n + d.approvedMs, 0),
    coveredMs: rows.reduce((n, r) => n + r.activeMs + r.idleMs + r.addedMs, 0),
    postSeconds: rows.reduce((n, r) => n + r.seconds, 0),
    rows: rows.length,
  };
}

function unmatchedReason({ reason }: UnmatchedEntry): string {
  switch (reason.code) {
    case "noMatch":
      return reason.reason ? `Claude: ${reason.reason}` : "Claude found no ticket for it.";
    case "missing":
      return "Claude’s answer does not mention it.";
    case "ticketNotListed":
      return `Claude chose ${reason.ticketKey || "a ticket"}, which is not in your list.`;
    case "knownKeyNotListed":
      return `Your work names ${reason.ticketKey}, which is not in your list.`;
    case "noKnownKey":
      return "Your linked work names no ticket.";
    case "severalKnownKeys":
      return `Your linked work names several tickets: ${reason.ticketKeys.join(", ")}.`;
  }
}

const CONFIDENCE: Record<"high" | "medium" | "low", { label: string; tone: Tone }> = {
  high: { label: "High confidence", tone: "success" },
  medium: { label: "Medium confidence", tone: "info" },
  low: { label: "Low confidence", tone: "warn" },
};

/** "Demo Shop · Development". */
function about(entry: DraftEntry): string {
  return [entry.project, entry.category && CATEGORY_LABEL[entry.category]].filter(Boolean).join(" · ") || "No project";
}

function EntryLine({ entry }: { entry: DraftEntry }) {
  return (
    <>
      <p className="text-sm">
        <span className="text-muted tabular-nums">{entry.startTime}</span>{" "}
        <span className="font-semibold tabular-nums">{formatDuration(entry.approvedMs)}</span>{" "}
        <span className="text-muted">{about(entry)}</span>
        {entry.addedMs > 0 && <Badge className="ml-2">Added by you</Badge>}
      </p>
      <p className={cx("text-sm break-words whitespace-pre-line", entry.note ? "text-fg" : "text-faint")}>
        {entry.note ?? "No note"}
      </p>
    </>
  );
}

function Warnings({ warnings, name }: { warnings: DraftWarning[]; name: (id: number) => string }) {
  if (warnings.length === 0) return null;
  const text = (w: DraftWarning) => {
    switch (w.code) {
      case "unknownEntries":
        return `Claude named ${plural(w.count, "entry", "entries")} that ${w.count === 1 ? "does" : "do"} not exist; ignored.`;
      case "repeatedEntries":
        return `Claude named ${w.entryIds.length === 1 ? "an entry" : "entries"} more than once (${w.entryIds.map(name).join("; ")}); only the first place counts.`;
      case "knownKeyWins":
        return `${name(w.entryId)}: your work names ${w.ticketKey}, so Claude’s choice (${w.suggested || "another ticket"}) was not used.`;
      case "commentCut":
        return `The comment for ${w.ticketKey} on ${formatLongDate(w.date)} was cut to 1,000 characters.`;
    }
  };
  return (
    <Banner tone="warn" title="The app corrected this draft">
      <ul className="list-disc space-y-0.5 pl-5">
        {warnings.map((w, i) => (
          <li key={i}>{text(w)}</li>
        ))}
      </ul>
    </Banner>
  );
}

type Assign = (entryIds: number[], ticketKey: string, day: string) => void;
type EditRows = (change: (edits: Edits) => Edits) => void;

export function DraftReview({
  draft,
  prepared,
  edits,
  onEdit,
  busy,
  moved,
  onAssign,
}: {
  draft: WorklogDraft;
  prepared: PreparedDraft;
  edits: Edits;
  onEdit: EditRows;
  busy: boolean;
  /** The row the last change went to. */
  moved: { key: string; message: string } | null;
  onAssign: Assign;
}) {
  const root = useRef<HTMLDivElement>(null);
  // The picker that was used is gone or stands elsewhere: go on from the row it led to.
  useEffect(() => {
    if (!moved) return;
    const rows = [...(root.current?.querySelectorAll<HTMLElement>("[data-row]") ?? [])];
    const row = rows.find((r) => r.dataset.row === moved.key);
    row?.querySelector<HTMLElement>("[data-ticket-picker]")?.focus();
  }, [moved]);

  const byId = new Map(prepared.entries.map((e) => [e.id, e]));
  const name = (id: number) => {
    const entry = byId.get(id);
    return entry ? `${formatLongDate(entry.date)} ${entry.startTime ?? ""}`.trim() : "An entry";
  };
  const days = draft.days.filter((d) => d.approvedMs > 0 || d.draftCount > 0);
  return (
    <div ref={root} className="space-y-6">
      <Banner title="Nothing is posted to Jira">
        Posting comes in a later version. For now, judge the matching: is each entry on the right ticket, and does the
        comment say what you did? Everyone who can see a ticket will be able to read its comments.
      </Banner>
      <p className="sr-only" role="status">
        {moved?.message}
      </p>
      <Warnings warnings={draft.warnings} name={name} />

      {draft.unmatched.length > 0 && (
        <section aria-labelledby="unmatched-title" data-unmatched>
          <h3 id="unmatched-title" className="text-md font-semibold text-fg">
            Unmatched ({draft.unmatched.length})
          </h3>
          <p className="mb-2 text-sm text-muted">These entries have no ticket and will not be logged until you choose one.</p>
          <ul className="space-y-2">
            {draft.unmatched.map((u) => {
              const entry = byId.get(u.entryId);
              if (!entry) return null;
              return (
                <li key={u.entryId} className="rounded-lg border border-warn/40 bg-surface px-4 py-3">
                  <div className="flex flex-wrap items-start gap-x-4 gap-y-2">
                    <div className="min-w-0 flex-1 basis-72">
                      <p className="text-sm font-medium">{formatLongDate(entry.date)}</p>
                      <EntryLine entry={entry} />
                      <p className="mt-1 text-sm break-words text-muted">{unmatchedReason(u)}</p>
                    </div>
                    <TicketPicker
                      className="w-72! max-w-full"
                      tickets={prepared.tickets}
                      value={null}
                      disabled={busy}
                      label={`Ticket for ${name(entry.id)}`}
                      onChoose={(key) => onAssign([entry.id], key, entry.date)}
                    />
                  </div>
                </li>
              );
            })}
          </ul>
        </section>
      )}

      {days.map((day) => {
        const rows = draft.rows.filter((row) => row.date === day.date);
        return (
          <DaySection key={day.date} day={day} draft={draft} edits={edits}>
            {rows.length > 0 ? (
              <ul className="space-y-2">
                {rows.map((row) => (
                  <Row
                    key={rowKey(row)}
                    row={row}
                    entries={row.entryIds.flatMap((id) => byId.get(id) ?? [])}
                    prepared={prepared}
                    edits={edits}
                    onEdit={onEdit}
                    busy={busy}
                    onAssign={onAssign}
                  />
                ))}
              </ul>
            ) : (
              <p className="text-sm text-muted">No worklog for this day yet.</p>
            )}
          </DaySection>
        );
      })}
    </div>
  );
}

function DaySection({
  day,
  draft,
  edits,
  children,
}: {
  day: DayTotals;
  draft: WorklogDraft;
  edits: Edits;
  children: ReactNode;
}) {
  const sum = totals(draft, edits.ticked, day.date);
  const left = sum.approvedMs - sum.coveredMs;
  return (
    <section aria-label={formatLongDate(day.date)} data-day={day.date}>
      <div className="mb-2 flex flex-wrap items-baseline gap-x-4">
        <h3 className="flex-1 text-md font-semibold text-fg">{formatLongDate(day.date)}</h3>
        <p className="text-sm text-muted tabular-nums">
          {formatDuration(sum.approvedMs)} approved · {formatDuration(sum.postSeconds * 1000)} to post
          {left > 0 && <span className="text-warn"> · {formatDuration(left)} left out</span>}
        </p>
      </div>
      {day.draftCount > 0 && (
        <Banner tone="warn" className="mb-2">
          {plural(day.draftCount, "entry is", "entries are")} still in draft, so the time of this day is incomplete.
        </Banner>
      )}
      {children}
    </section>
  );
}

function Row({
  row,
  entries,
  prepared,
  edits,
  onEdit,
  busy,
  onAssign,
}: {
  row: DraftRow;
  entries: DraftEntry[];
  prepared: PreparedDraft;
  edits: Edits;
  onEdit: EditRows;
  busy: boolean;
  onAssign: Assign;
}) {
  const key = rowKey(row);
  const ticked = isTicked(row, edits.ticked);
  const comment = edits.comments[key] ?? row.comment;
  const what = `${row.ticketKey} on ${formatLongDate(row.date)}`;
  const confidence = row.confidence && CONFIDENCE[row.confidence];
  return (
    <li
      data-row={key}
      className={cx("rounded-lg border bg-surface px-4 py-3", ticked ? "border-strong" : "border-dashed border-subtle")}
    >
      <div className="flex items-start gap-3">
        <Checkbox
          className="mt-1.5"
          aria-label={`Log ${what}`}
          checked={ticked}
          disabled={!row.canPost}
          onChange={(e) => {
            const value = e.target.checked;
            onEdit((now) => ({ ...now, ticked: { ...now.ticked, [key]: value } }));
          }}
        />
        <div className="min-w-0 flex-1 space-y-2">
          <div className="flex flex-wrap items-center gap-x-3 gap-y-2">
            <TicketPicker
              className="min-w-56 flex-1 basis-72"
              tickets={prepared.tickets}
              value={row.ticketKey}
              disabled={busy}
              label={`Ticket for the worklog of ${formatLongDate(row.date)}`}
              onChoose={(ticket) => onAssign(row.entryIds, ticket, row.date)}
            />
            <p className="text-sm whitespace-nowrap tabular-nums">
              {/* The entry's own clock time, as it goes to Jira. */}
              <span className="text-muted">{row.started.slice(11, 16)}</span>{" "}
              <span className="text-md font-semibold">
                {row.canPost ? formatDuration(row.seconds * 1000) : "Under 1m"}
              </span>
            </p>
          </div>
          <div className="flex flex-wrap items-center gap-2 text-sm text-muted">
            {confidence ? (
              <Badge tone={confidence.tone}>{confidence.label}</Badge>
            ) : (
              <Badge tone="accent">{row.knownKey ? "Named in your work" : "Chosen by you"}</Badge>
            )}
            {row.addedMs > 0 && <Badge>{formatDuration(row.addedMs)} added by you</Badge>}
            {!row.canPost && <span>Too short for Jira, which needs at least one minute.</span>}
            {row.reason && <span className="min-w-0 break-words">Claude: {row.reason}</span>}
          </div>
          <div>
            <Textarea
              aria-label={`Comment for ${what}`}
              placeholder="No comment"
              rows={2}
              maxLength={MAX_COMMENT}
              value={comment}
              onChange={(e) => {
                const value = e.target.value;
                onEdit((now) => ({ ...now, comments: { ...now.comments, [key]: value } }));
              }}
            />
            {comment.length > MAX_COMMENT - 200 && (
              <p className="text-right text-xs text-faint tabular-nums">
                {comment.length} of {MAX_COMMENT}
              </p>
            )}
          </div>
          <Disclosure summary={plural(entries.length, "entry", "entries")}>
            <ul className="divide-y divide-subtle rounded-md bg-surface-2 px-3">
              {entries.map((entry) => (
                <li key={entry.id} className="flex flex-wrap items-start gap-x-4 gap-y-2 py-2">
                  <div className="min-w-0 flex-1 basis-64">
                    <EntryLine entry={entry} />
                  </div>
                  {entries.length > 1 && (
                    <TicketPicker
                      className="w-60! max-w-full"
                      tickets={prepared.tickets}
                      value={row.ticketKey}
                      disabled={busy}
                      label={`Ticket for only the entry at ${entry.startTime ?? "this time"}`}
                      onChoose={(ticket) => onAssign([entry.id], ticket, row.date)}
                    />
                  )}
                </li>
              ))}
            </ul>
          </Disclosure>
        </div>
      </div>
    </li>
  );
}
