// Dev-only stand-in for the Log to Jira commands, part of mockTauri.ts. Made-up data only.
//
// Needs a connection: open the page with ?jira=connected. ?draft= shows what else can happen:
//   limit, nodraft, signedout  how a Claude run fails;  slow  it takes 20 s, to cancel it
//   empty  no approved entries;  big  too much for Claude;  jira  Jira refuses
//   many   200 tickets and more
// and ?post= what Jira does with worklogs, from DEMO-19 (the second) on:
//   failed   one ticket refuses it;  unknown  one is not confirmed, and the check finds it
//   missing  the same, and the check does not find it;  scope  the token may not add worklogs
//   logged   you logged time by hand;  slow  5 s each, to stop it
// and what it does when you remove one on the Review page:
//   refused  it may not be removed;  lost  the removal is not confirmed, and the check finds
//   it gone;  stays  the same, and the check finds the worklog still there;  gone  it was
//   removed or moved in Jira before;  together  entries 7 and 8 are in one worklog
// On the Review page entry 7 is always logged, and 8 perhaps. What is posted is kept until
// the page is loaded again.
// Claude's answer is wrong on purpose in some places, as the app's checks correct it.
import type {
  DraftEntry,
  DraftFailure,
  DraftInput,
  DraftOutcome,
  DraftRow,
  DraftTicket,
  JiraTickets,
  PostedRow,
  PreparedDraft,
  RowComment,
  WorklogDraft,
  WorklogMark,
} from "../api";

const MIN = 60_000;
export const draftCase = new URLSearchParams(location.search).get("draft");

const postCase = new URLSearchParams(location.search).get("post");

interface MockEntry extends DraftEntry {
  keys: string[];
  titles: string[];
}

let lastId = 0;
let open: {
  id: number;
  dates: string[];
  entries: MockEntry[];
  tickets: DraftTicket[];
  input: DraftInput;
  draft: WorklogDraft | null;
} | null = null;
let endRun: (() => void) | null = null;

function refuse(message: string): never {
  throw { kind: "invalid_input", message };
}

function datesBetween(start: string, end: string): string[] {
  const out: string[] = [];
  for (const d = new Date(`${start}T12:00:00Z`); d.toISOString().slice(0, 10) <= end; d.setUTCDate(d.getUTCDate() + 1)) {
    out.push(d.toISOString().slice(0, 10));
  }
  return out;
}

function entriesOf(dates: string[]): MockEntry[] {
  if (draftCase === "empty") return [];
  return dates.flatMap((date, n) => {
    const entry = (i: number, startTime: string, minutes: number, note: string | null, more: Partial<MockEntry> = {}): MockEntry => ({
      id: n * 10 + i, date, startTime, approvedMs: minutes * MIN, addedMs: 0, project: "Customer portal",
      category: "development", note, keys: [], titles: [], ...more,
    });
    return [
      entry(1, "08:30", 30, "Stand-up on the phone", { addedMs: 30 * MIN, project: null, category: "planning_coordination" }),
      entry(2, "09:02", 83, "Export schema 1.1 docs", { keys: ["DEMO-19"], titles: ["DEMO-19 Describe schema 1.1"] }),
      entry(3, "10:48", 47, "Rounding of the cart total"),
      entry(4, "13:10", 58, null, { category: "meeting_discussion" }),
      entry(5, "14:20", 92, "Cart total: tests", { titles: ["Round the total once"] }),
      entry(6, "16:10", 0.3, "Opened the certificate ticket", { keys: ["OPS-7"] }),
      entry(7, "16:30", 25, "Guide for new colleagues"),
    ];
  });
}

function inputOf(entries: MockEntry[], tickets: DraftTicket[], titles: boolean): DraftInput {
  const id = ++lastId;
  if (draftCase === "big") {
    return {
      id, json: null, developmentCount: 0,
      problem: "the entries and tickets are 312 KiB, and at most 256 KiB can be sent to Claude; choose a shorter range",
    };
  }
  const json = JSON.stringify({
    entries: entries.map((e) => ({
      id: e.id, date: e.date, minutes: Math.round(e.approvedMs / MIN), time: e.addedMs > 0 ? "added" : "observed",
      project: e.project ?? undefined, category: e.category, note: e.note ?? undefined, ticketKeys: e.keys,
      ...(titles ? { development: e.titles.map((title) => ({ kind: "commit", title })) } : {}),
    })),
    tickets: tickets.map((t) => ({
      key: t.key, summary: t.summary, type: t.issueType ?? undefined, status: t.status ?? undefined, parent: t.parent ?? undefined,
    })),
  });
  return { id, json, problem: null, developmentCount: titles ? entries.reduce((n, e) => n + e.titles.length, 0) : 0 };
}

/** The first day still has a draft entry. */
function daysOf(dates: string[], entries: MockEntry[]) {
  return dates.map((date, i) => ({
    date,
    approvedMs: entries.filter((e) => e.date === date).reduce((n, e) => n + e.approvedMs, 0),
    draftCount: i === 0 ? 1 : 0,
  }));
}

function prepare(start: string, end: string, titles: boolean, list: JiraTickets): PreparedDraft {
  if (draftCase === "jira") {
    refuse("Jira rejected the sign-in (401). The token may have expired (tokens last at most 365 days); replace it.");
  }
  const dates = datesBetween(start, end);
  const all = entriesOf(dates);
  const entries = all.filter((e) => !markOf(e));
  const tickets = (entries.length > 0 ? list.tickets : []).map(({ parentKey, parentSummary, ...t }) => ({
    ...t,
    parent: parentKey ? { key: parentKey, summary: parentSummary ?? "" } : null,
  }));
  const input = inputOf(entries, tickets, titles);
  open = { id: input.id, dates, entries, tickets, input, draft: null };
  return {
    input,
    days: daysOf(dates, entries),
    tickets,
    ticketsComplete: list.complete,
    entries: entries.map(({ keys: _keys, titles: _titles, ...e }) => e),
    logged: all.flatMap(({ keys: _keys, titles: _titles, ...e }) => {
      const mark = markOf(e);
      return mark ? [{ ...e, ticketKey: mark.ticketKey, confirmed: mark.confirmed }] : [];
    }),
    ticketsNotFound: entries.length > 0 ? ["DEMO-404"] : [],
  };
}

function current(id: unknown) {
  if (open?.id !== id) refuse("This draft is no longer open. Get the entries and tickets again.");
  return open!;
}

function rowOf(entries: MockEntry[], ticketKey: string, more: Partial<DraftRow> = {}): DraftRow {
  const added = entries.reduce((n, e) => n + e.addedMs, 0);
  const total = entries.reduce((n, e) => n + e.approvedMs, 0);
  const seconds = Math.round(total / MIN) * 60;
  return {
    date: entries[0].date, ticketKey, entryIds: entries.map((e) => e.id),
    started: `${entries[0].date}T${entries[0].startTime}:00.000+0700`,
    seconds, activeMs: total - added, idleMs: 0, addedMs: added, comment: entries.flatMap((e) => e.note ?? []).join("\n"),
    confidence: null, reason: null, knownKey: entries.every((e) => e.keys[0] === ticketKey), canPost: seconds >= 60, ...more,
  };
}

function makeDraft(claude: boolean): WorklogDraft {
  const { dates, entries, tickets } = open!;
  const listed = (key: string) => tickets.some((t) => t.key === key);
  const draft: WorklogDraft = { rows: [], unmatched: [], warnings: [], days: daysOf(dates, entries) };
  for (const date of dates) {
    const ofDay = entries.filter((e) => e.date === date);
    const [call, docs, cart, meeting, tests, certificate, guide] = [1, 2, 3, 4, 5, 6, 7].map((i) => ofDay.find((e) => e.id % 10 === i));
    for (const e of [docs, certificate]) {
      if (!e) continue;
      if (listed(e.keys[0])) draft.rows.push(rowOf([e], e.keys[0]));
      else draft.unmatched.push({ entryId: e.id, reason: { code: "knownKeyNotListed", ticketKey: e.keys[0] } });
    }
    // After posting, the rest has no ticket.
    if (claude && listed("DEMO-12") && cart && tests && guide && call && meeting && docs) {
      draft.rows.push(
        rowOf([cart, tests], "DEMO-12", {
          comment: "Fixed the rounding of the cart total and added tests.", confidence: "high",
          reason: "The notes name the cart total, like the ticket.",
        }),
        rowOf([guide], "DEMO-23", {
          comment: "Worked on the onboarding guide.", confidence: "low", reason: "“Guide” may mean the onboarding guide.",
        }),
      );
      draft.unmatched.push(
        { entryId: call.id, reason: { code: "noMatch", reason: "No ticket is about daily meetings." } },
        { entryId: meeting.id, reason: { code: "ticketNotListed", ticketKey: "DEMO-999" } },
      );
      draft.warnings.push({ code: "knownKeyWins", entryId: docs.id, ticketKey: "DEMO-19", suggested: "DEMO-23" });
    } else {
      for (const e of [call, cart, meeting, tests, guide]) {
        if (e) draft.unmatched.push({ entryId: e.id, reason: { code: "noKnownKey" } });
      }
    }
  }
  if (claude) draft.warnings.push({ code: "unknownEntries", count: 1 });
  return sorted(draft);
}

function sorted(draft: WorklogDraft): WorklogDraft {
  draft.rows.sort((a, b) => (a.started < b.started ? -1 : 1));
  draft.unmatched.sort((a, b) => a.entryId - b.entryId);
  return draft;
}

/** Like `Draft::assign`: a row that moves as a whole takes its comment along. */
function assign(ids: number[], ticketKey: string, comments: RowComment[]): WorklogDraft {
  const { draft, entries } = open!;
  const of = (wanted: number[]) => entries.filter((e) => wanted.includes(e.id));
  const rows: DraftRow[] = [];
  const incoming = new Map<string, { ids: number[]; comments: string[] }>();
  for (const old of draft!.rows) {
    const edited = comments.find((c) => c.date === old.date && c.ticketKey === old.ticketKey);
    const row = { ...old, comment: edited ? edited.comment.trim() : old.comment };
    const stays = row.entryIds.filter((id) => !ids.includes(id));
    if (row.ticketKey === ticketKey || stays.length === row.entryIds.length) rows.push(row);
    else if (stays.length === 0) incoming.set(row.date, { ids: row.entryIds, comments: [row.comment] });
    else rows.push(rowOf(of(stays), row.ticketKey, { comment: row.comment, confidence: row.confidence, reason: row.reason }));
  }
  for (const e of of(ids)) {
    const part = incoming.get(e.date) ?? { ids: [], comments: [] };
    if (!part.ids.includes(e.id)) {
      part.ids.push(e.id);
      if (e.note) part.comments.push(e.note);
    }
    incoming.set(e.date, part);
  }
  for (const [date, part] of incoming) {
    const i = rows.findIndex((r) => r.date === date && r.ticketKey === ticketKey);
    const there = i >= 0 ? rows.splice(i, 1)[0] : null;
    const comment = [...new Set([there?.comment, ...part.comments].filter(Boolean))].join("\n");
    const all = of([...(there?.entryIds ?? []), ...part.ids]);
    rows.push(rowOf(all, ticketKey, { comment, confidence: there?.confidence ?? null, reason: there?.reason ?? null }));
  }
  return sorted({ ...draft!, rows, unmatched: draft!.unmatched.filter((u) => !ids.includes(u.entryId)) });
}

function claudeRun(id: unknown): DraftOutcome | Promise<DraftOutcome> {
  const mine = current(id);
  const failed = (reason: DraftFailure["reason"], message: string): DraftFailure => ({ status: "failed", reason, message });
  if (endRun) return failed("busy", "A draft is already being made.");
  return new Promise((resolve) => {
    const done = (outcome: DraftOutcome) => {
      window.clearTimeout(timer);
      endRun = null;
      resolve(outcome);
    };
    const answer = (): DraftOutcome => {
      if (draftCase === "limit") return failed("usageLimit", "You've hit your session limit · resets 3:45pm");
      if (draftCase === "nodraft") return failed("noDraft", "Claude did not return a usable draft. Try again or choose by hand.");
      if (draftCase === "signedout") return failed("notReady", "Run `claude` in a terminal once and sign in.");
      mine.draft = makeDraft(true);
      return { status: "ready", draft: mine.draft };
    };
    const timer = window.setTimeout(() => done(answer()), draftCase === "slow" ? 20_000 : 1_500);
    endRun = () => done(failed("cancelled", "The draft was cancelled."));
  });
}

// ----- posting ------------------------------------------------------------------------

interface MockWorklog {
  /** The day of the draft's entries, as their ids repeat; null for those of the Review page. */
  date: string | null;
  entryIds: number[];
  ticketKey: string;
  seconds: number;
  confirmed: boolean;
  removing: boolean;
  sentAt: number;
}

const together = postCase === "together";
const worklogs = new Map<number, MockWorklog>([
  [1, { date: null, entryIds: together ? [7, 8] : [7], ticketKey: "DEMO-19", seconds: together ? 6780 : 4980, confirmed: true, removing: false, sentAt: 0 }],
  [2, { date: null, entryIds: together ? [] : [8], ticketKey: "OPS-7", seconds: 1800, confirmed: false, removing: false, sentAt: 0 }],
]);
/** The day the Review page shows. */
export const reviewed = { date: "" };
let stopped = false;
let postRunning = false;

function markOf(entry: { id: number; date: string }) {
  return [...worklogs.values()].find((w) => w.date === entry.date && w.entryIds.includes(entry.id));
}

async function post(id: unknown, wanted: RowComment[], report: (row: PostedRow) => void): Promise<PostedRow[]> {
  const { draft } = current(id);
  if (postRunning) refuse("Worklogs are already being posted or checked.");
  postRunning = true;
  stopped = false;
  let ended = false;
  const results: PostedRow[] = [];
  for (const [i, want] of wanted.entries()) {
    const { date, ticketKey } = want;
    const row = draft!.rows.find((r) => r.date === date && r.ticketKey === ticketKey)!;
    const stoppedBefore = stopped;
    const outcome = (): Omit<PostedRow, "date" | "ticketKey"> => {
      if (ended) return { state: "notSent", message: "Not sent, because an earlier worklog did not get through.", worklogId: null };
      if (stoppedBefore) return { state: "notSent", message: "Not sent: you stopped before it.", worklogId: null };
      const worklogId = worklogs.size + 1;
      const save = (confirmed: boolean) =>
        worklogs.set(worklogId, {
          date, entryIds: row.entryIds, ticketKey, seconds: row.seconds, confirmed, removing: false, sentAt: Date.now(),
        });
      if (postCase === "scope") {
        ended = true;
        return {
          state: "failed", worklogId,
          message: "the token is missing the scope write:jira-work. Create a token that has it and replace this one.",
        };
      }
      const odd = i === Math.min(1, wanted.length - 1) && !wasOdd;
      if (odd && postCase === "failed") {
        wasOdd = true;
        return { state: "failed", worklogId, message: "Jira did not accept the worklog (400). Time tracking may be off, or the ticket does not allow it." };
      }
      if (odd && (postCase === "unknown" || postCase === "missing")) {
        wasOdd = ended = true;
        save(false);
        return {
          state: "unknown", worklogId,
          message: "Jira did not confirm this worklog, so it may or may not be there. Use Check in Jira before logging this time again.",
        };
      }
      save(true);
      console.info("[mockTauri] worklog", { ...want, started: row.started, seconds: row.seconds });
      return { state: "posted", message: null, worklogId };
    };
    if (!ended && !stopped) await new Promise((r) => window.setTimeout(r, postCase === "slow" ? 5_000 : 700));
    const result = { date, ticketKey, ...outcome() };
    results.push(result);
    report(result);
  }
  postRunning = false;
  return results;
}
let wasOdd = false;

async function check(id: number) {
  await new Promise((r) => window.setTimeout(r, 700));
  const worklog = worklogs.get(id)!;
  if (worklog.removing) {
    if (postCase !== "stays") {
      worklog.entryIds = [];
      return { state: "removed", message: null };
    }
    if (Date.now() - worklog.sentAt < 10_000) {
      return { state: "unknown", message: "It is still in Jira, but Jira may still be removing it. Check again in a minute." };
    }
    worklog.confirmed = true;
    worklog.removing = false;
    return { state: "posted", message: "It is still in Jira. You can remove it again." };
  }
  if (postCase !== "missing") {
    worklog.confirmed = true;
    return { state: "posted", message: null };
  }
  if (Date.now() - worklog.sentAt < 10_000) {
    return { state: "unknown", message: "It is not in Jira yet, but Jira may still be working on it. Check again in a minute." };
  }
  worklog.entryIds = [];
  return { state: "failed", message: "It is not in Jira. You can log this time again." };
}

async function remove(id: number) {
  await new Promise((r) => window.setTimeout(r, 900));
  const worklog = worklogs.get(id)!;
  if (postCase === "refused") {
    refuse(
      'Jira did not remove the worklog (400). Your account may lack the permission "Delete own worklogs" in this project.',
    );
  }
  if (postCase === "lost" || postCase === "stays") {
    Object.assign(worklog, { confirmed: false, removing: true, sentAt: Date.now() });
    return {
      state: "unknown",
      message:
        "Jira did not confirm the removal, so the worklog may or may not still be there. Use Check in Jira before logging this time again.",
    };
  }
  worklog.entryIds = [];
  console.info("[mockTauri] removed worklog", id);
  return {
    state: "removed",
    message:
      postCase === "gone"
        ? `The worklog was no longer on ${worklog.ticketKey}. If someone moved it to another ticket, it is still in Jira there; look before you log this time again.`
        : null,
  };
}

function marks(entryIds: number[]): WorklogMark[] {
  return [...worklogs].flatMap(([worklogId, w]) =>
    w.entryIds
      .filter((id) => w.date === null && entryIds.includes(id))
      .map((entryId) => ({
        entryId, worklogId, ticketKey: w.ticketKey, confirmed: w.confirmed, removing: w.removing, changed: false,
        site: "demo.atlassian.net", date: reviewed.date, seconds: w.seconds, entryCount: w.entryIds.length,
      })),
  );
}

/** The answer to a Log to Jira command; `tickets` lists those of the mock's Jira. */
export function handleDrafting(cmd: string, args: Record<string, unknown>, tickets: () => JiraTickets): unknown {
  switch (cmd) {
    case "prepare_worklog_draft":
      return prepare(String(args.startDate), String(args.endDate), Boolean(args.includeTitles), tickets());
    case "set_draft_titles": {
      const draft = current(args.id);
      draft.input = inputOf(draft.entries, draft.tickets, Boolean(args.includeTitles));
      draft.id = draft.input.id;
      return draft.input;
    }
    case "draft_with_claude":
      console.info("[mockTauri] text for Claude", current(args.id).input.json);
      return claudeRun(args.id);
    case "cancel_claude_draft": {
      const running = endRun !== null;
      endRun?.();
      return running;
    }
    case "draft_without_claude": {
      const draft = current(args.id);
      endRun?.();
      draft.draft = makeDraft(false);
      return draft.draft;
    }
    case "assign_draft_entries": {
      const draft = current(args.id);
      draft.draft = assign(args.entryIds as number[], String(args.ticketKey), args.comments as RowComment[]);
      return draft.draft;
    }
    case "find_logged_time": {
      const rows = args.rows as RowComment[];
      const found = postCase === "logged" ? [{ date: rows[0].date, ticketKey: rows[0].ticketKey, seconds: 2700 }] : [];
      return new Promise((r) => window.setTimeout(() => r(found), 600));
    }
    case "post_worklogs":
      return post(args.id, args.rows as RowComment[], (args.onResult as { onmessage: (row: PostedRow) => void }).onmessage);
    case "stop_posting":
      stopped = true;
      return null;
    case "check_worklog":
      return check(Number(args.worklogId));
    case "remove_worklog":
      return remove(Number(args.worklogId));
    case "get_worklog_marks":
      return marks(args.entryIds as number[]);
    case "close_worklog_draft":
      if (open?.id === args.id) {
        open = null;
        endRun?.();
      }
      return null;
    default:
      return undefined;
  }
}
