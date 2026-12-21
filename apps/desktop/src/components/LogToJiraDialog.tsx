// Log to Jira (ADR-0022): from approved entries to Jira worklogs, in the steps Entries and
// tickets, Draft, Review and Result. Nothing is posted before you confirm the question
// after Review.
//
// The app holds the entries, the tickets and the draft; this dialog refers to them by the
// id of the text that was shown. Every date, start and duration shown here comes from the
// app, also when posting. Closing the dialog forgets the draft, not what was posted.
import { useCallback, useEffect, useRef, useState } from "react";
import { CalendarRange, FileJson, ListChecks, Send, Sparkles, Ticket } from "lucide-react";
import {
  api,
  errorMessage,
  type ClaudeOverview,
  type DraftEntry,
  type DraftFailure,
  type DraftRow,
  type JiraOverview,
  type LoggedEntry,
  type PreparedDraft,
  type WorklogDraft,
  type WorklogState,
} from "../api";
import { formatBytes, formatDuration, formatLongDate, inclusiveDays } from "../lib/format";
import {
  Banner,
  Button,
  Checkbox,
  ConfirmDialog,
  Dialog,
  Disclosure,
  EmptyState,
  Field,
  Input,
  SegmentedControl,
  Skeleton,
  Spinner,
  Stat,
  Switch,
  cx,
} from "../ui";
import { ConfirmPost, PostResults, canSendAgain, rowComment, type RowResult, type Results } from "./LogToJiraPosting";
import { DraftReview, isTicked, rowKey, totals, type Edits } from "./LogToJiraReview";
import { plural } from "./sources/SourceParts";

const MAX_DAYS = 31;

// Frontend preferences, never in the database (as for the export switch).
const TITLES_KEY = "worklog.jira.includeTitles";
const ALLOWED_KEY = "worklog.jira.workDataAllowed";

function remembered(key: string): boolean {
  try {
    return localStorage.getItem(key) === "true";
  } catch {
    return false;
  }
}

function remember(key: string, value: boolean) {
  try {
    if (value) localStorage.setItem(key, "true");
    else localStorage.removeItem(key);
  } catch {
    // Not remembered; it still applies to this draft.
  }
}

type Step = "entries" | "draft" | "review" | "result";

const STEPS: { step: Step; label: string }[] = [
  { step: "entries", label: "Entries and tickets" },
  { step: "draft", label: "Draft" },
  { step: "review", label: "Review" },
  { step: "result", label: "Result" },
];

function Steps({ current }: { current: Step }) {
  return (
    <ol className="mb-5 flex flex-wrap gap-x-5 gap-y-1 text-sm" aria-label="Steps">
      {STEPS.map(({ step, label }, i) => (
        <li
          key={step}
          aria-current={step === current ? "step" : undefined}
          className={cx("flex items-center gap-2", step === current ? "font-semibold text-fg" : "text-muted")}
        >
          <span
            aria-hidden
            className={cx(
              "inline-flex size-5 items-center justify-center rounded-full text-xs tabular-nums",
              step === current ? "bg-accent text-accent-fg" : "bg-surface-2",
            )}
          >
            {i + 1}
          </span>
          {label}
        </li>
      ))}
    </ol>
  );
}

// ----- what is sent -------------------------------------------------------------------

function SentText({ json }: { json: string }) {
  const [view, setView] = useState<"sent" | "readable">("sent");
  return (
    <Disclosure summary="Show exactly what is sent">
      <div className="space-y-2">
        <div className="flex flex-wrap items-center gap-3">
          <SegmentedControl
            label="How to show it"
            size="sm"
            value={view}
            onChange={setView}
            options={[
              { value: "sent", label: "As sent" },
              { value: "readable", label: "With line breaks" },
            ]}
          />
          <span className="text-sm text-muted">{formatBytes(new TextEncoder().encode(json).length)}</span>
        </div>
        <pre
          tabIndex={0}
          aria-label="Text for Claude"
          data-sent-json
          className="max-h-64 overflow-auto rounded-lg border border-subtle bg-surface-2 p-3 font-mono text-xs break-words whitespace-pre-wrap text-fg"
        >
          {view === "sent" ? json : JSON.stringify(JSON.parse(json), null, 2)}
        </pre>
        <p className="text-xs text-muted">
          Claude also gets the app’s fixed instructions, which are the same every time and hold none of your data.
          Window titles, app names, drafts, and your Jira site, email and token are never sent.
        </p>
      </div>
    </Disclosure>
  );
}

// ----- the dialog ---------------------------------------------------------------------

export function LogToJiraDialog({
  onClose,
  date,
  today,
  onGoToSources,
  onGoToSettings,
}: {
  onClose: () => void;
  date: string;
  today: string;
  onGoToSources: () => void;
  onGoToSettings: () => void;
}) {
  const [step, setStep] = useState<Step>("entries");
  const [jira, setJira] = useState<JiraOverview | null>(null);
  const [claude, setClaude] = useState<ClaudeOverview | null>(null);
  const [error, setError] = useState<string | null>(null);

  const [mode, setMode] = useState<"day" | "range">("day");
  const [start, setStart] = useState(date);
  const [end, setEnd] = useState(date);
  const [includeTitles, setIncludeTitles] = useState(() => remembered(TITLES_KEY));
  const [allowedBefore] = useState(() => remembered(ALLOWED_KEY));
  const [allowed, setAllowed] = useState(allowedBefore);

  const [busy, setBusy] = useState<"prepare" | "titles" | "byHand" | "assign" | null>(null);
  const [prepared, setPrepared] = useState<PreparedDraft | null>(null);
  const [failure, setFailure] = useState<DraftFailure | null>(null);
  const [cancelling, setCancelling] = useState(false);
  const [draft, setDraft] = useState<WorklogDraft | null>(null);
  const [edits, setEdits] = useState<Edits>({ comments: {}, ticked: {} });
  const [moved, setMoved] = useState<{ key: string; message: string } | null>(null);
  const [leaving, setLeaving] = useState<"close" | "back" | null>(null);
  /** The rows of the open question. */
  const [toConfirm, setToConfirm] = useState<DraftRow[] | null>(null);
  /** The rows you confirmed, with the comments they were posted with. */
  const [chosen, setChosen] = useState<DraftRow[]>([]);
  const [results, setResults] = useState<Results>({});
  const [posting, setPosting] = useState(false);
  const [stopping, setStopping] = useState(false);

  // The draft the app holds for this dialog, so it can be forgotten whatever happens.
  const openId = useRef<number | null>(null);
  const mounted = useRef(false);
  const forget = useCallback(() => {
    if (openId.current !== null) void api.closeWorklogDraft(openId.current).catch(() => {});
    openId.current = null;
  }, []);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      forget();
    };
  }, [forget]);

  const loadClaude = useCallback(() => {
    setClaude(null);
    api
      .getClaudeOverview()
      .then((overview) => mounted.current && setClaude(overview))
      .catch((e) => mounted.current && setError(errorMessage(e)));
  }, []);
  useEffect(() => {
    api
      .getJiraOverview()
      .then((overview) => mounted.current && setJira(overview))
      .catch((e) => mounted.current && setError(errorMessage(e)));
    loadClaude();
  }, [loadClaude]);

  // Buttons of the earlier step are gone, so focus goes to the new step.
  const body = useRef<HTMLDivElement>(null);
  const shownStep = useRef(step);
  useEffect(() => {
    if (shownStep.current !== step) body.current?.focus();
    shownStep.current = step;
  }, [step]);

  const [from, to] = mode === "day" ? [date, date] : [start, end];
  let invalid: string | null = null;
  if (!from || !to) invalid = "Choose both dates.";
  else if (to < from) invalid = "The last day is before the first day.";
  else if (to > today) invalid = "The range cannot end after today.";
  else if (inclusiveDays(from, to) > MAX_DAYS) {
    invalid = `At most ${MAX_DAYS} days at once (selected: ${inclusiveDays(from, to)}).`;
  }

  function choosingDates(change: () => void) {
    change();
    forget();
    setPrepared(null);
    setFailure(null);
    setError(null);
  }

  async function prepare() {
    setBusy("prepare");
    setError(null);
    setFailure(null);
    setPrepared(null);
    try {
      const next = await api.prepareWorklogDraft(from, to, includeTitles);
      openId.current = next.input.id;
      if (mounted.current) setPrepared(next);
      else forget();
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setBusy(null);
    }
  }

  async function changeTitles(include: boolean) {
    setIncludeTitles(include);
    remember(TITLES_KEY, include);
    if (!prepared) return;
    setBusy("titles");
    setError(null);
    try {
      const input = await api.setDraftTitles(prepared.input.id, include);
      openId.current = input.id;
      if (mounted.current) setPrepared({ ...prepared, input });
      else forget();
    } catch (e) {
      // What is shown no longer fits the switch, so it must not be sent.
      setPrepared(null);
      setError(errorMessage(e));
    } finally {
      setBusy(null);
    }
  }

  function review(next: WorklogDraft) {
    setDraft(next);
    setEdits({ comments: {}, ticked: {} });
    setMoved(null);
    setStep("review");
  }

  // Goes up with every start, so the answer of a run that was left behind is ignored.
  const attempt = useRef(0);
  async function draftWithClaude() {
    if (!prepared) return;
    setStep("draft");
    setFailure(null);
    setError(null);
    setCancelling(false);
    const mine = ++attempt.current;
    // Continued by hand or closed in the meantime.
    const superseded = () => !mounted.current || attempt.current !== mine;
    try {
      const outcome = await api.draftWithClaude(prepared.input.id);
      if (superseded()) return;
      if (outcome.status === "ready") review(outcome.draft);
      else {
        setFailure(outcome);
        if (outcome.reason === "cancelled") setStep("entries");
        if (outcome.reason === "notReady") loadClaude();
      }
    } catch (e) {
      if (superseded()) return;
      setError(errorMessage(e));
      setStep("entries");
    }
  }

  async function cancelClaude() {
    setCancelling(true);
    // Not running any more: the answer is on its way.
    if (!(await api.cancelClaudeDraft().catch(() => false))) setCancelling(false);
  }

  async function byHand() {
    if (!prepared) return;
    attempt.current += 1;
    setBusy("byHand");
    setError(null);
    try {
      // Also ends a Claude run that is still going.
      review(await api.draftWithoutClaude(prepared.input.id));
      setFailure(null);
    } catch (e) {
      setError(errorMessage(e));
      setStep("entries");
    } finally {
      setBusy(null);
    }
  }

  async function assign(entryIds: number[], ticketKey: string, day: string) {
    if (!prepared || !draft) return;
    setBusy("assign");
    setError(null);
    const sent = edits.comments;
    const comments = draft.rows
      .filter((row) => sent[rowKey(row)] !== undefined)
      .map((row) => ({ date: row.date, ticketKey: row.ticketKey, comment: sent[rowKey(row)] }));
    try {
      const next = await api.assignDraftEntries(prepared.input.id, entryIds, ticketKey, comments);
      setDraft(next);
      const keys = new Set(next.rows.map(rowKey));
      setEdits((now) => ({
        // Sent comments are in the new rows; what was typed since then is kept.
        comments: Object.fromEntries(Object.entries(now.comments).filter(([k, v]) => keys.has(k) && v !== sent[k])),
        ticked: Object.fromEntries(Object.entries(now.ticked).filter(([k]) => keys.has(k))),
      }));
      setMoved({
        key: rowKey({ date: day, ticketKey }),
        message: `${plural(entryIds.length, "entry", "entries")} moved to ${ticketKey}`,
      });
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setBusy(null);
    }
  }

  async function post(rows: DraftRow[]) {
    if (!prepared) return;
    const set = (row: Pick<DraftRow, "date" | "ticketKey">, result: RowResult) =>
      mounted.current && setResults((now) => ({ ...now, [rowKey(row)]: result }));
    setStep("result");
    setError(null);
    setPosting(true);
    setStopping(false);
    const reported = new Set<string>();
    for (const row of rows) set(row, { state: "waiting" });
    try {
      const all = await api.postWorklogs(prepared.input.id, rows.map(rowComment), (result) => {
        reported.add(rowKey(result));
        set(result, result);
      });
      for (const result of all) set(result, result);
    } catch (e) {
      const missing = rows.filter((row) => !reported.has(rowKey(row)));
      // Refused before anything was sent, as a rule. The app knows what it saved.
      const marks = await api.getWorklogMarks(missing.flatMap((row) => row.entryIds)).catch(() => null);
      for (const row of missing) {
        const mark = marks?.find((m) => row.entryIds.includes(m.entryId));
        const state: WorklogState = mark?.confirmed ? "posted" : mark || !marks ? "unknown" : "notSent";
        set(row, { state, message: null, worklogId: mark?.worklogId ?? null });
      }
      if (mounted.current) setError(errorMessage(e));
    } finally {
      if (mounted.current) setPosting(false);
    }
  }

  function stopPosting() {
    setStopping(true);
    void api.stopPosting().catch(() => setStopping(false));
  }

  function leave(how: "close" | "back") {
    if (how === "close") onClose();
    else {
      setDraft(null);
      setMoved(null);
      setStep("entries");
    }
  }

  const drafting = step === "draft" && !failure;
  function requestClose() {
    if (drafting) void cancelClaude();
    else if (posting) stopPosting();
    else if (step === "review") setLeaving("close");
    else onClose();
  }

  const ready = claude?.state === "ready";
  const entries = prepared?.entries ?? [];
  const canSend =
    ready && allowed && busy === null && prepared !== null && prepared.input.json !== null && prepared.tickets.length > 0;

  // ----- steps --------------------------------------------------------------------------

  const errorBanner = error && (
    <Banner tone="danger" className="mb-4">
      {error}
    </Banner>
  );

  let content;
  let footer;
  if (step === "result" && prepared) {
    const again = chosen.filter((row) => canSendAgain(results[rowKey(row)]));
    content = (
      <PostResults
        rows={chosen}
        tickets={prepared.tickets}
        results={results}
        posting={posting}
        stopping={stopping}
        onChecked={(key, result) => setResults((now) => ({ ...now, [key]: result }))}
      />
    );
    footer = posting ? (
      <Button disabled={stopping} onClick={stopPosting}>
        Stop after this one
      </Button>
    ) : (
      <>
        {again.length > 0 && <Button onClick={() => setToConfirm(again)}>Send {plural(again.length, "worklog", "worklogs")} again…</Button>}
        <Button variant="primary" onClick={onClose}>
          Done
        </Button>
      </>
    );
  } else if (step === "review" && draft && prepared) {
    const sum = totals(draft, edits.ticked);
    const left = sum.approvedMs - sum.coveredMs;
    content = (
      <DraftReview
        draft={draft}
        prepared={prepared}
        edits={edits}
        onEdit={setEdits}
        busy={busy !== null}
        moved={moved}
        onAssign={(ids, key, day) => void assign(ids, key, day)}
      />
    );
    footer = (
      <div className="flex w-full flex-wrap items-center gap-x-6 gap-y-3" data-draft-totals>
        <dl className="flex min-w-0 flex-1 flex-wrap gap-x-6 gap-y-1 text-sm">
          <div className="flex gap-1.5">
            <dt className="text-muted">Approved</dt>
            <dd className="font-semibold tabular-nums">{formatDuration(sum.approvedMs)}</dd>
          </div>
          <div className="flex gap-1.5">
            <dt className="text-muted">To post</dt>
            <dd className="font-semibold tabular-nums">
              {formatDuration(sum.postSeconds * 1000)} in {plural(sum.rows, "worklog", "worklogs")}
            </dd>
          </div>
          {left > 0 && (
            <div className="flex gap-1.5 text-warn">
              <dt>Left out</dt>
              <dd className="font-semibold tabular-nums">{formatDuration(left)}</dd>
            </div>
          )}
        </dl>
        <div className="flex gap-2">
          <Button onClick={() => setLeaving("back")}>Back</Button>
          <Button
            variant="primary"
            icon={<Send size={16} />}
            disabled={sum.rows === 0 || busy !== null}
            onClick={() => {
              const ticked = draft.rows.filter((row) => isTicked(row, edits.ticked));
              setToConfirm(ticked.map((row) => ({ ...row, comment: edits.comments[rowKey(row)] ?? row.comment })));
            }}
          >
            Post {plural(sum.rows, "worklog", "worklogs")}…
          </Button>
        </div>
      </div>
    );
  } else if (step === "draft" && prepared) {
    content = failure ? (
      <Banner
        tone={failure.reason === "noDraft" ? "danger" : "warn"}
        title={failure.reason === "usageLimit" ? "Your Claude usage limit is reached" : "No draft was made"}
      >
        <p>{failure.message}</p>
        <p className="mt-1">You can go on without Claude: the app fills in the tickets your work names, and you choose the rest.</p>
      </Banner>
    ) : (
      <div className="flex flex-col items-center gap-3 py-10 text-center" role="status">
        <Spinner size={24} />
        <p className="text-md font-semibold text-fg">{cancelling ? "Cancelling…" : "Claude is drafting your worklogs"}</p>
        <p className="max-w-md text-base text-muted">
          Matching {plural(entries.length, "entry", "entries")} to {plural(prepared.tickets.length, "ticket", "tickets")}. This can
          take up to two minutes. Nothing is posted to Jira before you have reviewed it.
        </p>
      </div>
    );
    footer = failure ? (
      <>
        <Button
          onClick={() => {
            setFailure(null);
            setStep("entries");
          }}
        >
          Back
        </Button>
        <Button loading={busy === "byHand"} onClick={() => void byHand()}>
          Go on without Claude
        </Button>
        <Button variant="primary" disabled={!canSend} onClick={() => void draftWithClaude()}>
          Try again
        </Button>
      </>
    ) : (
      <>
        <Button loading={busy === "byHand"} onClick={() => void byHand()}>
          Go on without Claude
        </Button>
        <Button disabled={cancelling} onClick={() => void cancelClaude()}>
          Cancel
        </Button>
      </>
    );
  } else if (!jira) {
    content = !error && <Skeleton className="h-40 rounded-lg" />;
    footer = <Button onClick={onClose}>Close</Button>;
  } else if (!jira.connection || !jira.connection.tokenStored) {
    content = (
      <EmptyState
        icon={<Ticket size={20} />}
        title={jira.connection ? "The Jira token is missing" : "Jira is not connected"}
        action={
          <Button variant="primary" onClick={onGoToSources}>
            Go to Sources
          </Button>
        }
      >
        {jira.connection
          ? (jira.connection.tokenError ?? "It is no longer in Windows Credential Manager. Enter it again with Replace token.")
          : "Connect your Jira Cloud site on the Sources page first."}
      </EmptyState>
    );
    footer = <Button onClick={onClose}>Close</Button>;
  } else {
    content = (
      <div className="space-y-5">
        <div>
          <SegmentedControl
            label="What to log"
            value={mode}
            onChange={(value) => busy === null && choosingDates(() => setMode(value))}
            options={[
              { value: "day", label: "This day", icon: <FileJson size={14} /> },
              { value: "range", label: "Date range", icon: <CalendarRange size={14} /> },
            ]}
          />
          {mode === "day" ? (
            <p className="mt-2 text-sm text-muted">{formatLongDate(date)}</p>
          ) : (
            <div className="mt-3 flex flex-wrap items-end gap-3">
              <Field label="First day">
                <Input
                  type="date"
                  className="w-40"
                  value={start}
                  max={today}
                  disabled={busy !== null}
                  onChange={(e) => choosingDates(() => setStart(e.target.value))}
                />
              </Field>
              <Field label="Last day">
                <Input
                  type="date"
                  className="w-40"
                  value={end}
                  max={today}
                  disabled={busy !== null}
                  onChange={(e) => choosingDates(() => setEnd(e.target.value))}
                />
              </Field>
              {!invalid && <p className="mb-2 text-sm text-muted">{plural(inclusiveDays(from, to), "day", "days")}</p>}
            </div>
          )}
          {invalid && <p className="mt-2 text-sm text-danger-text">{invalid}</p>}
        </div>

        {failure?.reason === "cancelled" && <Banner>The draft was cancelled. You can start again or go on without Claude.</Banner>}
        {busy === "prepare" && <Spinner label={`Reading your entries and asking ${jira.connection.site} for your tickets…`} />}
        {!prepared && busy === null && (
          <p className="text-sm text-muted">
            The app reads your approved entries and fetches your tickets from {jira.connection.site}. Nothing is sent to
            Claude yet.
          </p>
        )}
        {prepared && entries.length === 0 && (
          <EmptyState
            icon={<ListChecks size={20} />}
            title={prepared.logged.length > 0 ? "Nothing left to log" : "No approved entries"}
          >
            {prepared.logged.length > 0
              ? "Every approved entry is logged to Jira already, or may be."
              : prepared.days.some((d) => d.draftCount > 0)
                ? "There are only drafts. Approve them on the Review page, then come back."
                : "Approve entries on the Review page first. Only approved entries are logged."}
          </EmptyState>
        )}
        {prepared && prepared.logged.length > 0 && <Logged entries={prepared.logged} />}
        {prepared && entries.length > 0 && (
          <Prepared
            prepared={prepared}
            includeTitles={includeTitles}
            busy={busy !== null}
            onTitles={(value) => void changeTitles(value)}
          />
        )}
        {prepared && entries.length > 0 && (
          <>
            {!claude && <Spinner label="Checking Claude Code…" />}
            {claude && !ready && (
              <Banner
                tone="warn"
                title="Claude cannot be used now"
                action={
                  <div className="flex gap-2">
                    <Button size="sm" onClick={loadClaude}>
                      Check again
                    </Button>
                    <Button size="sm" variant="ghost" onClick={onGoToSettings}>
                      Open Settings
                    </Button>
                  </div>
                }
              >
                {claude.message} You can go on without Claude.
              </Banner>
            )}
            {prepared.input.json !== null &&
              (allowedBefore ? (
                <p className="text-sm text-muted">
                  With Claude, this work data goes to Anthropic under your own account.
                </p>
              ) : (
                <div className="rounded-lg border border-warn/30 bg-warn-soft px-4 py-3" data-work-data-notice>
                  <p className="font-semibold text-warn">This is work data</p>
                  <p className="mt-0.5 mb-2 text-base text-fg/80">
                    Drafting with Claude sends your notes and ticket titles to Anthropic, under your own account and its
                    privacy settings. Check that your employer allows this.
                  </p>
                  <Checkbox
                    label="I checked: I may send this data to Claude"
                    checked={allowed}
                    onChange={(e) => {
                      setAllowed(e.target.checked);
                      remember(ALLOWED_KEY, e.target.checked);
                    }}
                  />
                </div>
              ))}
          </>
        )}
      </div>
    );
    footer = (
      <>
        {ready && !allowed && prepared?.input.json && entries.length > 0 && (
          <p className="mr-auto self-center text-sm text-muted">To use Claude, confirm the notice on work data.</p>
        )}
        <Button onClick={onClose}>Close</Button>
        {prepared && entries.length > 0 ? (
          <>
            <Button loading={busy === "byHand"} disabled={busy !== null} onClick={() => void byHand()}>
              Go on without Claude
            </Button>
            <Button variant="primary" icon={<Sparkles size={16} />} disabled={!canSend} onClick={() => void draftWithClaude()}>
              Draft with Claude
            </Button>
          </>
        ) : (
          <Button
            variant="primary"
            icon={<Ticket size={16} />}
            loading={busy === "prepare"}
            disabled={invalid !== null || busy !== null}
            onClick={() => void prepare()}
          >
            Get entries and tickets
          </Button>
        )}
      </>
    );
  }

  return (
    <>
      <Dialog
        open
        onOpenChange={(open) => !open && requestClose()}
        title="Log to Jira"
        description="Turn approved entries into Jira worklogs. Nothing is posted before you review and confirm it."
        width={step === "review" ? "xl" : "lg"}
        footer={footer}
      >
        <div ref={body} tabIndex={-1} className="focus:outline-none" data-step={step}>
          <Steps current={step} />
          {errorBanner}
          {content}
        </div>
      </Dialog>
      <ConfirmDialog
        open={leaving !== null}
        onOpenChange={(open) => !open && setLeaving(null)}
        title="Discard this draft?"
        confirmLabel="Discard draft"
        danger
        onConfirm={() => {
          if (leaving) leave(leaving);
        }}
      >
        The draft and your changes to it are not saved. Your entries stay as they are.
      </ConfirmDialog>
      {toConfirm && prepared && jira?.connection && (
        <ConfirmPost
          draftId={prepared.input.id}
          site={jira.connection.site}
          rows={toConfirm}
          unmatched={step === "review" ? (draft?.unmatched.length ?? 0) : 0}
          onCancel={() => setToConfirm(null)}
          onConfirm={() => {
            if (step === "review") setChosen(toConfirm);
            void post(toConfirm);
          }}
        />
      )}
    </>
  );
}

/** Entries left out because they are logged, or may be. */
function Logged({ entries }: { entries: LoggedEntry[] }) {
  const unsure = entries.filter((e) => !e.confirmed).length;
  return (
    <Banner
      tone={unsure > 0 ? "warn" : "info"}
      title={`${plural(entries.length, "approved entry is", "approved entries are")} left out`}
    >
      <p>
        {unsure === 0
          ? "Already logged to Jira:"
          : `Already logged to Jira, or perhaps: ${plural(unsure, "entry was", "entries were")} not confirmed. Check ${unsure === 1 ? "it" : "them"} from the Review page.`}
      </p>
      <ul className="mt-1 max-h-32 space-y-0.5 overflow-y-auto text-sm" data-logged>
        {entries.map((e) => (
          <li key={e.id} className="tabular-nums">
            {formatLongDate(e.date)}, {e.startTime} · {formatDuration(e.approvedMs)} · {e.ticketKey}
            {!e.confirmed && " (not confirmed)"}
          </li>
        ))}
      </ul>
    </Banner>
  );
}

function Prepared({
  prepared,
  includeTitles,
  busy,
  onTitles,
}: {
  prepared: PreparedDraft;
  includeTitles: boolean;
  busy: boolean;
  onTitles: (include: boolean) => void;
}) {
  const { entries, days, tickets, input } = prepared;
  const sum = (f: (e: DraftEntry) => number) => entries.reduce((total, e) => total + f(e), 0);
  const added = sum((e) => e.addedMs);
  const withDrafts = days.filter((d) => d.draftCount > 0);
  const draftCount = withDrafts.reduce((n, d) => n + d.draftCount, 0);
  return (
    <>
      <div className="grid grid-cols-2 gap-4 sm:grid-cols-4" data-draft-counts>
        <Stat size="sm" label="Entries" value={entries.length} detail={plural(new Set(entries.map((e) => e.date)).size, "day", "days")} />
        <Stat
          size="sm"
          label="Time"
          value={formatDuration(sum((e) => e.approvedMs))}
          detail={added > 0 ? `${formatDuration(added)} added by you` : undefined}
        />
        <Stat size="sm" label="Tickets" value={tickets.length} detail={prepared.ticketsComplete ? undefined : "not all of them"} />
        <Stat size="sm" label="Days with drafts" value={withDrafts.length} />
      </div>
      {withDrafts.length > 0 && (
        <Banner tone="warn">
          {plural(draftCount, "draft entry is", "draft entries are")} not included ({withDrafts.map((d) => formatLongDate(d.date)).join("; ")}).
          The time of {withDrafts.length === 1 ? "this day" : "these days"} is incomplete until you approve or delete{" "}
          {draftCount === 1 ? "it" : "them"}.
        </Banner>
      )}
      {tickets.length === 0 && (
        <Banner tone="warn">Your ticket query finds no tickets, so there is nothing to match. Change it under Sources → Jira.</Banner>
      )}
      {!prepared.ticketsComplete && (
        <Banner tone="warn">
          Your ticket query matches more tickets than the app lists, so a ticket may be missing. Narrow it under Sources →
          Jira.
        </Banner>
      )}
      {prepared.ticketsNotFound.length > 0 && (
        <Banner>
          Your work names {prepared.ticketsNotFound.join(", ")}, which Jira does not show to your account. Choose another
          ticket for {prepared.ticketsNotFound.length === 1 ? "it" : "them"} in the review.
        </Banner>
      )}
      <Switch
        checked={includeTitles}
        disabled={busy}
        onCheckedChange={onTitles}
        label="Include development titles"
        description={
          includeTitles
            ? `Also sends the titles and branches of your own commits and pull or merge requests linked to these entries${
                input.json === null ? "" : ` (${input.developmentCount} here)`
              }.`
            : "Off: Claude gets notes, projects, categories and ticket keys, but no commit or request titles."
        }
      />
      {input.json !== null && <SentText json={input.json} />}
      {input.problem !== null && (
        <Banner tone="warn" title="Too much for Claude">
          {input.problem.charAt(0).toUpperCase() + input.problem.slice(1)}. You can also go on without Claude.
        </Banner>
      )}
    </>
  );
}
