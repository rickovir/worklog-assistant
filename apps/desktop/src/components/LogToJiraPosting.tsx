// The last steps of Log to Jira: the question before anything is posted, and the result of
// each worklog. The app posts one worklog at a time and never sends one again whose outcome
// it does not know; Check in Jira looks for it there.
import { useEffect, useRef, useState } from "react";
import { Check, CircleAlert, Clock, Search, Trash2, X } from "lucide-react";
import {
  api,
  errorMessage,
  type DraftRow,
  type DraftTicket,
  type LoggedTime,
  type PostedRow,
  type RowComment,
  type WorklogState,
} from "../api";
import { formatDuration, formatLongDate } from "../lib/format";
import { Badge, Banner, Button, ConfirmDialog, Spinner, cx, type Tone } from "../ui";
import { rowKey } from "./LogToJiraReview";
import { plural } from "./sources/SourceParts";

/** A row while it waits for its turn, or its result. */
export type RowResult = { state: "waiting" } | Pick<PostedRow, "state" | "message" | "worklogId">;

export type Results = Record<string, RowResult>;

/** Rows that are not in Jira for certain, so they may be sent again. */
export function canSendAgain(result: RowResult | undefined): boolean {
  return result?.state === "failed" || result?.state === "notSent";
}

/** The app's shorter errors start in lower case and have no full stop. */
export function sentence(text: string): string {
  const capital = text.charAt(0).toUpperCase() + text.slice(1);
  return /[.!?]$/.test(capital) ? capital : `${capital}.`;
}

// ----- the question -------------------------------------------------------------------

export function ConfirmPost({
  draftId,
  site,
  rows,
  unmatched,
  onCancel,
  onConfirm,
}: {
  draftId: number;
  site: string;
  /** The ticked rows with their comments as you left them. */
  rows: (DraftRow & { comment: string })[];
  unmatched: number;
  onCancel: () => void;
  onConfirm: () => void;
}) {
  const [logged, setLogged] = useState<LoggedTime[] | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  // The rows cannot change while this is open.
  const asked = useRef(rows);
  useEffect(() => {
    let open = true;
    api
      .findLoggedTime(draftId, asked.current.map(rowComment))
      .then((found) => open && setLogged(found))
      .catch((e) => open && setProblem(errorMessage(e)));
    return () => {
      open = false;
    };
  }, [draftId]);

  const seconds = rows.reduce((n, row) => n + row.seconds, 0);
  const empty = rows.filter((row) => row.comment.trim() === "").length;
  const dates = new Set(rows.map((row) => row.date)).size;
  return (
    <ConfirmDialog
      open
      onOpenChange={(open) => !open && onCancel()}
      title={`Post ${plural(rows.length, "worklog", "worklogs")} to Jira?`}
      confirmLabel={`Post ${plural(rows.length, "worklog", "worklogs")}`}
      disabled={!logged && !problem}
      onConfirm={onConfirm}
    >
      <div className="space-y-3" data-confirm-post>
        <p>
          <strong className="text-fg tabular-nums">{formatDuration(seconds * 1000)}</strong> on {plural(dates, "day", "days")}, to{" "}
          <strong className="break-words text-fg">{site}</strong>.
        </p>
        <p>
          Everyone who can see a ticket can read its worklog comments. Jira emails nobody about these worklogs. It
          lowers the remaining estimate of a ticket that has one.
        </p>
        {empty > 0 && <p>{plural(empty, "worklog has", "worklogs have")} no comment.</p>}
        {unmatched > 0 && <p>{plural(unmatched, "entry has", "entries have")} no ticket and will not be logged.</p>}
        {!logged && !problem && <Spinner label="Looking for time you already logged on these tickets…" />}
        {logged && logged.length > 0 && (
          <Banner tone="warn" title="You already logged time here">
            <ul className="space-y-0.5 text-sm">
              {logged.map((time) => (
                <li key={rowKey(time)}>
                  {time.ticketKey}, {formatLongDate(time.date)}: {formatDuration(time.seconds * 1000)}
                </li>
              ))}
            </ul>
            <p className="mt-1 text-sm">The app cannot tell whether it is the same work.</p>
          </Banner>
        )}
        {problem && (
          <Banner tone="warn" title="Could not look for time you already logged">
            <span className="text-sm">{sentence(problem)}</span>
          </Banner>
        )}
      </div>
    </ConfirmDialog>
  );
}

export function rowComment({ date, ticketKey, comment }: RowComment): RowComment {
  return { date, ticketKey, comment };
}

// ----- the results --------------------------------------------------------------------

const STATE: Record<WorklogState, { label: string; tone: Tone; icon: typeof Check }> = {
  posted: { label: "Posted", tone: "success", icon: Check },
  failed: { label: "Not in Jira", tone: "danger", icon: X },
  unknown: { label: "Not confirmed", tone: "warn", icon: CircleAlert },
  notSent: { label: "Not sent", tone: "neutral", icon: Clock },
  removed: { label: "Removed", tone: "neutral", icon: Trash2 },
};

/** "2 posted, 1 not confirmed." */
export function summary(rows: DraftRow[], results: Results): string {
  const count = (state: WorklogState) => rows.filter((row) => results[rowKey(row)]?.state === state).length;
  return (Object.keys(STATE) as WorklogState[])
    .filter((state) => count(state) > 0)
    .map((state) => `${count(state)} ${STATE[state].label.replace(/^[NPR]/, (c) => c.toLowerCase())}`)
    .join(", ");
}

export function PostResults({
  rows,
  tickets,
  results,
  posting,
  stopping,
  onChecked,
}: {
  rows: DraftRow[];
  tickets: DraftTicket[];
  results: Results;
  posting: boolean;
  stopping: boolean;
  onChecked: (key: string, result: RowResult) => void;
}) {
  const done = rows.filter((row) => (results[rowKey(row)]?.state ?? "waiting") !== "waiting").length;
  const has = (state: WorklogState) => rows.some((row) => results[rowKey(row)]?.state === state);
  // One at a time, so the first that waits is the one being sent.
  const sending = posting ? rows.find((row) => results[rowKey(row)]?.state === "waiting") : undefined;
  return (
    <div className="space-y-4">
      <p role="status" className="text-md font-semibold text-fg" data-post-summary>
        {posting
          ? stopping
            ? "Stopping after this worklog…"
            : `Posting worklog ${Math.min(done + 1, rows.length)} of ${rows.length}…`
          : `${summary(rows, results)}.`}
      </p>
      {!posting && has("unknown") && (
        <Banner tone="warn" title="Jira did not confirm every worklog">
          It may or may not be there, so the app will not send it again by itself. Check in Jira looks for it. Until
          then its entries count as logged, and you can also check it later from the Review page.
        </Banner>
      )}
      <ul className="space-y-2">
        {rows.map((row) => (
          <ResultRow
            key={rowKey(row)}
            row={row}
            summary={tickets.find((t) => t.key === row.ticketKey)?.summary}
            result={results[rowKey(row)] ?? { state: "waiting" }}
            sending={row === sending}
            posting={posting}
            onChecked={(result) => onChecked(rowKey(row), result)}
          />
        ))}
      </ul>
      {!posting && has("posted") && (
        <p className="text-sm text-muted">
          If a worklog is on the wrong ticket, you can remove it from its entry on the Review page.
        </p>
      )}
      {!posting && (has("failed") || has("notSent")) && (
        <p className="text-sm text-muted">
          To change a ticket or a comment, close this and start a new draft. Entries that are logged are left out of it.
        </p>
      )}
    </div>
  );
}

function ResultRow({
  row,
  summary,
  result,
  sending,
  posting,
  onChecked,
}: {
  row: DraftRow;
  summary: string | undefined;
  result: RowResult;
  sending: boolean;
  posting: boolean;
  onChecked: (result: RowResult) => void;
}) {
  const [checking, setChecking] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const item = useRef<HTMLLIElement>(null);

  async function check(worklogId: number) {
    setChecking(true);
    setProblem(null);
    try {
      const { state, message } = await api.checkWorklog(worklogId);
      onChecked({ state, message, worklogId });
      // The button is gone once the answer is known.
      if (state !== "unknown") item.current?.focus();
    } catch (e) {
      setProblem(errorMessage(e));
    } finally {
      setChecking(false);
    }
  }

  const known = result.state === "waiting" ? null : STATE[result.state];
  const message = problem ?? (result.state === "waiting" ? null : result.message);
  return (
    <li
      ref={item}
      tabIndex={-1}
      data-result={rowKey(row)}
      data-state={result.state}
      className={cx(
        "rounded-lg border bg-surface px-4 py-3 focus:outline-none focus-visible:ring-2 focus-visible:ring-accent",
        result.state === "unknown" ? "border-warn/40" : result.state === "failed" ? "border-danger/30" : "border-subtle",
      )}
    >
      <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
        <span className="font-semibold text-fg">{row.ticketKey}</span>
        <span className="min-w-0 flex-1 basis-40 truncate text-muted" title={summary}>
          {summary}
        </span>
        <span className="text-sm text-muted">{formatLongDate(row.date)}</span>
        <span className="text-sm font-semibold tabular-nums">{formatDuration(row.seconds * 1000)}</span>
        {known ? (
          <Badge tone={known.tone} icon={<known.icon size={11} />}>
            {known.label}
          </Badge>
        ) : sending ? (
          <Spinner label="Sending…" />
        ) : (
          <Badge>Waiting</Badge>
        )}
      </div>
      {message && <p className="mt-1 text-sm break-words text-muted">{sentence(message)}</p>}
      {result.state === "unknown" && result.worklogId !== null && (
        <Button
          size="sm"
          className="mt-2"
          icon={<Search size={14} />}
          loading={checking}
          disabled={checking || posting}
          aria-label={`Check ${row.ticketKey} on ${formatLongDate(row.date)} in Jira`}
          onClick={() => result.worklogId !== null && void check(result.worklogId)}
        >
          Check in Jira
        </Button>
      )}
    </li>
  );
}
