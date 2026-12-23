// Dev-only stand-in for the Tauri backend (docs/proposals/phase-ui-revamp.md, decision F).
// Loaded by main.tsx only when `import.meta.env.DEV` is set and the page is not running
// inside Tauri, so the UI can be checked in a plain browser with `npm run dev`. It never
// touches the real database; every answer is made-up fixture data. Not part of the
// production bundle.
import type {
  Allocation,
  AllocationEvent,
  AllocationView,
  CategoryRulesView,
  ClaudeOverview,
  ClaudeState,
  DailyDashboard,
  DayReview,
  ExportResult,
  GitHubOverview,
  GitLabOverview,
  GitOverview,
  JiraAccess,
  JiraOverview,
  JiraTicket,
  JiraTickets,
  JiraTokenKind,
  PrivacyPolicy,
  ProjectOverview,
  Suggestion,
  TrackerStatus,
  TrackingSession,
  WindowContextDay,
} from "../api";
import { draftCase, handleDrafting, reviewed } from "./mockDrafting";

type Args = Record<string, unknown> | undefined;

const MIN = 60_000;

/** Local `hh:mm` on local `date` as an ISO instant. */
function at(date: string, hhmm: string): string {
  return new Date(`${date}T${hhmm}:00`).toISOString();
}

function todayKey(): string {
  const d = new Date();
  const p = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())}`;
}

// ----- tracker and privacy ------------------------------------------------------------

let running: TrackingSession | null = null;

function status(): TrackerStatus {
  if (!running) return { session: null, current: null };
  return {
    session: running,
    current: {
      kind: "activity",
      startedAt: new Date(Date.now() - 4 * MIN).toISOString(),
      details: {
        pid: 4120,
        processName: "Code.exe",
        executablePath: "C:\\Program Files\\Microsoft VS Code\\Code.exe",
        windowTitle: "DayReviewPanel.tsx - worklog-assistant - Visual Studio Code",
        titleState: "full",
      },
    },
  } as TrackerStatus;
}

let privacy: PrivacyPolicy = {
  titleMode: "full",
  rules: [
    { id: 1, matchKind: "process_name", pattern: "KeePassXC.exe", action: "exclude", enabled: true },
    { id: 2, matchKind: "title_contains", pattern: "Private", action: "redact_title", enabled: true },
  ],
};

// ----- dashboard ----------------------------------------------------------------------

function session(id: number, date: string, from: string, to: string, status: TrackingSession["status"]): TrackingSession {
  return { id, startedAt: at(date, from), endedAt: at(date, to), lastHeartbeatAt: at(date, to), status };
}

function dashboard(date: string): DailyDashboard {
  const start = new Date(`${date}T00:00:00`);
  const end = new Date(start.getTime() + 24 * 60 * MIN);
  const day = { date, start: start.toISOString(), end: end.toISOString() };
  if (date < "2026-12-01") {
    return {
      day,
      generatedAt: new Date().toISOString(),
      summary: {
        trackedMs: 0, activeMs: 0, idleMs: 0, inactivityMs: 0, lockedMs: 0, unrecordedMs: 0,
        sessionCount: 0, interruptedCount: 0,
      },
      apps: [],
      sessions: [],
    };
  }
  const app = (processName: string, windowTitle: string) => ({
    pid: 1,
    processName,
    executablePath: `C:\\Program Files\\${processName}`,
    windowTitle,
    titleState: "full" as const,
  });
  const s1 = session(11, date, "09:02", "12:05", "stopped");
  const s2 = session(12, date, "13:10", "17:40", "interrupted");
  return {
    day,
    generatedAt: new Date().toISOString(),
    summary: {
      trackedMs: 453 * MIN,
      activeMs: 401 * MIN,
      idleMs: 52 * MIN,
      inactivityMs: 40 * MIN,
      lockedMs: 12 * MIN,
      unrecordedMs: 5 * MIN,
      sessionCount: 2,
      interruptedCount: 1,
    },
    apps: [
      { key: "code", kind: "application", name: "Code.exe", executablePath: null, activeMs: 182 * MIN, share: 0.454, activityCount: 64 },
      { key: "chrome", kind: "application", name: "chrome.exe", executablePath: null, activeMs: 96 * MIN, share: 0.239, activityCount: 88 },
      { key: "teams", kind: "application", name: "ms-teams.exe", executablePath: null, activeMs: 58 * MIN, share: 0.145, activityCount: 12 },
      { key: "wt", kind: "application", name: "WindowsTerminal.exe", executablePath: null, activeMs: 41 * MIN, share: 0.102, activityCount: 40 },
      { key: "excluded", kind: "excluded", name: null, executablePath: null, activeMs: 14 * MIN, share: 0.035, activityCount: 3 },
      { key: "explorer", kind: "application", name: "explorer.exe", executablePath: null, activeMs: 10 * MIN, share: 0.025, activityCount: 9 },
    ],
    sessions: [
      {
        session: s1,
        startedAt: s1.startedAt,
        endedAt: s1.endedAt!,
        startsBeforeDay: false,
        endsAfterDay: false,
        live: false,
        activeMs: 160 * MIN,
        idleMs: 23 * MIN,
        entries: [
          { kind: "activity", startedAt: at(date, "09:02"), endedAt: at(date, "10:25"), durationMs: 83 * MIN, app: app("Code.exe", "api.ts - worklog-assistant - Visual Studio Code") },
          { kind: "idle", startedAt: at(date, "10:25"), endedAt: at(date, "10:48"), durationMs: 23 * MIN, reason: "inactivity" },
          { kind: "activity", startedAt: at(date, "10:48"), endedAt: at(date, "12:05"), durationMs: 77 * MIN, app: app("chrome.exe", "Merge request !42 · GitLab") },
        ],
      },
      {
        session: s2,
        startedAt: s2.startedAt,
        endedAt: s2.endedAt!,
        startsBeforeDay: false,
        endsAfterDay: false,
        live: false,
        activeMs: 241 * MIN,
        idleMs: 29 * MIN,
        entries: [
          { kind: "activity", startedAt: at(date, "13:10"), endedAt: at(date, "14:08"), durationMs: 58 * MIN, app: app("ms-teams.exe", "Sprint planning | Microsoft Teams") },
          { kind: "idle", startedAt: at(date, "14:08"), endedAt: at(date, "14:20"), durationMs: 12 * MIN, reason: "locked" },
          { kind: "activity", startedAt: at(date, "14:20"), endedAt: at(date, "17:23"), durationMs: 183 * MIN, app: app("Code.exe", "DayReviewPanel.tsx - worklog-assistant - Visual Studio Code") },
          { kind: "gap", startedAt: at(date, "17:23"), endedAt: at(date, "17:28"), durationMs: 5 * MIN },
          { kind: "idle", startedAt: at(date, "17:28"), endedAt: at(date, "17:40"), durationMs: 12 * MIN, reason: "inactivity" },
        ],
      },
    ],
  };
}

// ----- projects, context and categories ---------------------------------------------

const projects: ProjectOverview = {
  projects: [
    {
      id: 1, name: "Worklog Assistant", description: "Privacy-first worklog desktop app",
      createdAt: "2026-11-01T08:00:00Z", archivedAt: null, evidenceCount: 214,
      aliases: [{ id: 1, kind: "folder", value: "worklog-assistant" }, { id: 2, kind: "title_keyword", value: "Worklog" }],
    },
    {
      id: 2, name: "Customer Portal", description: null,
      createdAt: "2026-11-03T08:00:00Z", archivedAt: null, evidenceCount: 57,
      aliases: [{ id: 3, kind: "name", value: "portal" }],
    },
    {
      id: 3, name: "Legacy Billing", description: "Maintenance only",
      createdAt: "2026-10-01T08:00:00Z", archivedAt: "2026-11-20T08:00:00Z", evidenceCount: 12, aliases: [],
    },
  ],
  repositories: [
    {
      key: { type: "remote", host: "gitlab.example.com", port: null, path: "tools/worklog-assistant" },
      label: "gitlab.example.com/tools/worklog-assistant", hostKind: "gitlab", projectId: 1, excluded: false,
      clones: [{ path: "C:\\Users\\dev\\projects\\worklog-assistant", excluded: false }], commits: 182,
      sharesHistoryWith: [], suggestion: { type: "none" },
    },
    {
      key: { type: "remote", host: "github.com", port: null, path: "acme/customer-portal" },
      label: "github.com/acme/customer-portal", hostKind: "github", projectId: null, excluded: false,
      clones: [{ path: "C:\\Users\\dev\\projects\\customer-portal", excluded: false }], commits: 41,
      sharesHistoryWith: [], suggestion: { type: "one", projectId: 2, alias: "portal" },
    },
  ],
  conflicts: [],
  ambiguousCount: 0,
  unresolvedCount: 1,
};

function windowContext(date: string): WindowContextDay {
  return {
    date,
    resolvedSeconds: 265 * 60,
    ambiguousSeconds: 77 * 60,
    unresolvedSeconds: 136 * 60,
    activities: [
      {
        activityId: 101, startedAt: at(date, "09:02"), endedAt: at(date, "10:25"), seconds: 83 * 60,
        processName: "Code.exe", windowTitle: "api.ts - worklog-assistant - Visual Studio Code", titleState: "full",
        status: "resolved", projectId: 1, projectIds: [1], repository: "gitlab.example.com/tools/worklog-assistant",
        basis: "folderAlias", explanation: "Folder alias “worklog-assistant” in the title", hits: [],
      },
      {
        activityId: 103, startedAt: at(date, "13:10"), endedAt: at(date, "14:08"), seconds: 58 * 60,
        processName: "ms-teams.exe", windowTitle: "Sprint planning | Microsoft Teams", titleState: "full",
        status: "unresolved", projectId: null, projectIds: [], repository: null, basis: null,
        explanation: "Nothing in the title names a project", hits: [],
      },
      {
        activityId: 104, startedAt: at(date, "10:48"), endedAt: at(date, "12:05"), seconds: 77 * 60,
        processName: "chrome.exe", windowTitle: "Merge request !42 · Worklog / Portal shared auth", titleState: "full",
        status: "ambiguous", projectId: null, projectIds: [1, 2], repository: null, basis: null,
        explanation: "Several projects match", hits: [],
      },
    ],
  };
}

function categoryRules(date: string): CategoryRulesView {
  return {
    rules: [
      { id: 1, pattern: { kind: "process_name", value: "Code.exe", key: "code.exe" }, category: "development", enabled: true, origin: "starter" },
      { id: 2, pattern: { kind: "process_name", value: "ms-teams.exe", key: "ms-teams.exe" }, category: "meeting_discussion", enabled: true, origin: "starter" },
      { id: 3, pattern: { kind: "title_keyword", value: "Merge request", key: "merge request" }, category: "review_testing", enabled: true, origin: "user" },
    ],
    missingStarterRules: 2,
    day: {
      date,
      categories: [
        { category: "development", ms: 223 * MIN },
        { category: "meeting_discussion", ms: 58 * MIN },
        { category: "research_documentation", ms: 0 },
        { category: "review_testing", ms: 77 * MIN },
        { category: "planning_coordination", ms: 0 },
        { category: "other_work", ms: 0 },
      ],
      conflictSeconds: 0,
      unclassifiedSeconds: 43 * 60,
      excludedSeconds: 14 * 60,
      activitySeconds: 401 * 60,
      idleSeconds: 52 * 60,
      ruleSeconds: [{ ruleId: 1, ms: 223 * MIN }, { ruleId: 2, ms: 58 * MIN }, { ruleId: 3, ms: 77 * MIN }],
      conflicts: [],
      unclassifiedApps: [{ processName: "chrome.exe", seconds: 19 * 60 }, { processName: "explorer.exe", seconds: 10 * 60 }],
    },
  };
}

// ----- day review ---------------------------------------------------------------------

function suggestion(date: string, id: string, from: string, to: string, extra: Partial<Suggestion>): Suggestion {
  const start = at(date, from);
  const end = at(date, to);
  const durationMs = new Date(end).getTime() - new Date(start).getTime();
  return {
    suggestionId: id,
    project: { status: "resolved", project: 1 },
    category: { status: "suggested", category: "development" },
    start,
    end,
    durationMs,
    members: [{ activityId: 1, sessionId: 11, start, end, durationMs }],
    interleaved: { activeMs: 0, idleMs: 0, unobservedMs: 0 },
    switchesPerHour: 4,
    fragmented: false,
    evidence: [],
    confidence: { project: "high", category: "high", overall: "high" },
    explanation: [
      { code: "folderAlias", alias: "worklog-assistant", atoms: 6 },
      { code: "categoryRule", matchKind: "process_name", ruleId: 1, atoms: 6 },
      { code: "evidenceLinked", kind: "commit", count: 3 },
    ],
    openSession: false,
    rejected: false,
    ...extra,
  };
}

function allocation(date: string, id: number, from: string, to: string, extra: Partial<Allocation>): AllocationView {
  const start = at(date, from);
  const end = at(date, to);
  const ms = new Date(end).getTime() - new Date(start).getTime();
  const slice = { source: { kind: "activity" as const, id: 200 + id }, start, end };
  return {
    allocation: {
      id,
      localDate: date,
      timeZone: "Asia/Jakarta",
      utcOffsetMinutes: 420,
      project: 1,
      category: "development",
      note: null,
      status: "draft",
      origin: "suggestion",
      suggestionId: null,
      slices: [slice],
      unobserved: null,
      evidence: [],
      basis: { engineVersion: 1, evidenceAvailable: true, slices: [] },
      engineVersion: 1,
      createdAt: new Date().toISOString(),
      updatedAt: new Date().toISOString(),
      approvedAt: null,
      ...extra,
    },
    observedMs: extra.unobserved ? 0 : ms,
    unobservedMs: extra.unobserved ? ms : 0,
    changes: [],
    orphaned: false,
  };
}

function dayReview(date: string): DayReview {
  reviewed.date = date;
  const empty = date < "2026-12-01";
  const suggestions = empty
    ? []
    : [
        suggestion(date, "s-1", "14:20", "17:23", {}),
        suggestion(date, "s-2", "13:10", "14:08", {
          project: { status: "unresolved" },
          category: { status: "suggested", category: "meeting_discussion" },
          confidence: { project: "unresolved", category: "high", overall: "low" },
          explanation: [
            { code: "unresolvedProject", reason: "noMatch", atoms: 2 },
            { code: "categoryRule", matchKind: "process_name", ruleId: 2, atoms: 2 },
            { code: "noDevEvents" },
          ],
        }),
        suggestion(date, "s-3", "10:48", "12:05", {
          project: { status: "ambiguous", projects: [1, 2] },
          category: { status: "suggested", category: "review_testing" },
          confidence: { project: "unresolved", category: "medium", overall: "medium" },
          fragmented: true,
          switchesPerHour: 31,
          interleaved: { activeMs: 6 * MIN, idleMs: 2 * MIN, unobservedMs: 0 },
          explanation: [
            { code: "ambiguousProject", reason: "severalProjects", atoms: 9 },
            { code: "categoryRule", matchKind: "title_keyword", ruleId: 3, atoms: 9 },
            { code: "fragmented", switchesPerHour: 31 },
          ],
        }),
      ];
  const allocations = empty
    ? []
    : [
        allocation(date, 7, "09:02", "10:25", { status: "approved", approvedAt: new Date().toISOString(), note: "Export schema 1.1 docs" }),
        allocation(date, 8, "08:30", "09:00", {
          origin: "unobserved_manual",
          category: "planning_coordination",
          slices: [],
          unobserved: { start: at(date, "08:30"), end: at(date, "09:00") },
          note: "Stand-up on the phone",
        }),
      ];
  // One draft that changed since you decided, so the approve warning can be seen.
  if (allocations[1]) allocations[1].changes = [{ code: "evidenceUnavailable" }];
  return {
    date,
    engineVersion: 1,
    ledger: {},
    observedSpan: empty ? null : { start: at(date, "09:02"), end: at(date, "17:40"), unobservedMs: 5 * MIN },
    anomalyCount: 0,
    totals: {
      suggestedMs: empty ? 0 : 318 * MIN,
      excludedMs: empty ? 0 : 14 * MIN,
      idleMs: empty ? 0 : 52 * MIN,
      liveTailMs: 0,
      allocatedActivityMs: empty ? 0 : 83 * MIN,
      allocatedIdleMs: 0,
      unobservedManualMs: empty ? 0 : 30 * MIN,
    },
    suggestions,
    idle: empty
      ? []
      : [
          { idlePeriodId: 1, sessionId: 11, start: at(date, "10:25"), end: at(date, "10:48"), durationMs: 23 * MIN, reason: "inactivity" },
          { idlePeriodId: 2, sessionId: 12, start: at(date, "14:08"), end: at(date, "14:20"), durationMs: 12 * MIN, reason: "locked" },
        ],
    excluded: [],
    markers: empty
      ? []
      : [
          { uid: "c1", kind: "commit", occurredAt: at(date, "09:48"), project: 1, upstreamPresent: true, suggestionIds: [] },
          { uid: "c2", kind: "commit", occurredAt: at(date, "16:02"), project: 1, upstreamPresent: true, suggestionIds: ["s-1"] },
          { uid: "r1", kind: "review", occurredAt: at(date, "11:30"), project: 2, upstreamPresent: true, suggestionIds: ["s-3"] },
        ],
    evidenceAvailable: true,
    allocations,
  };
}

function history(allocationId: number): AllocationEvent[] {
  return [
    { id: 1, allocationId, relatedIds: [], at: new Date(Date.now() - 3600_000).toISOString(), action: "create", before: null, after: null },
  ];
}

// ----- sources ------------------------------------------------------------------------

const git: GitOverview = {
  git: { path: "C:\\Program Files\\Git\\cmd\\git.exe", version: "2.47.1", error: null },
  scanRoots: ["C:\\Users\\dev\\projects"],
  manualRepositories: [],
  identities: [{ email: "dev@example.com", enabled: true, sources: ["git config"], userAdded: false }],
  repositories: [
    {
      path: "C:\\Users\\dev\\projects\\worklog-assistant", cloneId: "abc", state: "ok", errorCode: null, errorDetail: null,
      head: "master", worktreeCount: 1, commitsAdded: 3, lastSyncAt: new Date().toISOString(), lastOkAt: new Date().toISOString(), manual: false,
    },
  ],
};

const github: GitHubOverview = {
  connections: [
    {
      sourceId: 11, login: "dev-user", userId: 42, createdAt: "2026-11-02T09:00:00Z", tokenStored: true, tokenError: null,
      repositories: [
        {
          fullName: "acme/customer-portal", excluded: false, status: "ok", errorCode: null, errorDetail: null,
          lastSyncAt: new Date().toISOString(), lastOkAt: new Date().toISOString(), pullRequestsSeen: 4, itemsRecorded: 11,
        },
        {
          fullName: "acme/billing", excluded: false, status: "partial", errorCode: "forbidden",
          errorDetail: "GitHub refused review comments (403). Check access to see which permission is missing.",
          lastSyncAt: new Date().toISOString(), lastOkAt: null, pullRequestsSeen: 1, itemsRecorded: 2,
        },
      ],
    },
  ],
  localRepositories: ["acme/customer-portal", "acme/website"],
  storeOwnBodies: false,
};
const gitlab: GitLabOverview = {
  connections: [
    {
      sourceId: 21, instance: "gitlab.example.com", baseUrl: "https://gitlab.example.com", username: "dev", userId: 7,
      createdAt: "2026-11-05T09:00:00Z", tokenStored: false,
      tokenError: "The token is missing from Windows Credential Manager. Enter it again with Replace token.",
      projects: [
        {
          path: "tools/worklog-assistant", excluded: false, status: null, errorCode: null, errorDetail: null,
          lastSyncAt: null, mergeRequestsSeen: 0, itemsRecorded: 0,
        },
      ],
      localProjects: ["tools/worklog-assistant"],
    },
  ],
  storeOwnBodies: false,
};

// Jira starts unconnected. Made-up triggers for what cannot be shown otherwise:
//   site "unknown…"  the cloud ID is not found (unless it is entered by hand)
//   token "expired"  401;  token "noscope"  no read:jira-work
//   token "missing"  connects, and the token is then gone from the Credential Manager
//   query with "none" no tickets;  "many" over the limit;  "broken" refused by Jira

const JIRA_QUERY =
  "assignee = currentUser() AND (statusCategory != Done OR updated >= -31d) ORDER BY updated DESC";

let jira: JiraOverview = { connection: null, defaultQuery: JIRA_QUERY, ticketLimit: 200 };
// Open the page with ?jira=connected to start with a connection, or ?jira=notoken.
const jiraStart = new URLSearchParams(location.search).get("jira");
if (jiraStart) {
  jira.connection = {
    site: "demo.atlassian.net", accountName: "Dev User", email: "dev@example.com", tokenKind: "scoped", query: JIRA_QUERY,
    cloudId: "11223344-a1b2-3b33-c444-def123456789", createdAt: "2026-12-01T09:00:00Z",
    tokenStored: jiraStart !== "notoken", tokenError: null,
  };
}
let jiraToken = "";

function jiraError(message: string): never {
  throw { kind: "invalid_input", message };
}

function jiraAccess(): JiraAccess {
  const noScope = jiraToken === "noscope";
  const scopeError = "the token is missing the scope read:jira-work. Create a token that has it and replace this one.";
  const check = (endpoint: string, purpose: string, allowed: boolean) => ({
    endpoint, purpose, allowed, errorCode: allowed ? null : "missing_scope", errorDetail: allowed ? null : scopeError,
  });
  const endpoints = [
    check("GET /rest/api/3/myself", "who the token belongs to", true),
    check("GET /rest/api/3/configuration", "whether time tracking is on", true),
    check("GET /rest/api/3/search/jql", "your tickets", !noScope),
  ];
  if (!noScope) endpoints.push(check("GET /rest/api/3/issue/{key}", "a ticket that is not in the list", true));
  return {
    accountName: "Dev User",
    timeTracking: true,
    endpoints,
    warnings:
      jira.connection?.tokenKind === "classic"
        ? ["This token has no scopes: it can do everything your Jira account can. A token with scopes is safer."]
        : [],
  };
}

function jiraSaveToken(args: Record<string, unknown>, site: string, email: string, query: string) {
  const tokenKind = args.tokenKind as JiraTokenKind;
  const cloudId = (args.cloudId as string | null)?.trim() || null;
  if (tokenKind === "scoped" && !cloudId && site.startsWith("unknown")) {
    jiraError(
      "the cloud ID of this site could not be found. Check the site address, or copy the ID from admin.atlassian.com (Apps > Sites; it follows /s/ in the address bar).",
    );
  }
  const token = String(args.token).trim();
  if (token === "expired") {
    jiraError(
      "Jira rejected the sign-in (401). The token may have expired (tokens last at most 365 days); replace it. Also check the email address, and whether the token was created with scopes: if so it needs read:jira-user and read:jira-work.",
    );
  }
  jiraToken = token;
  jira = {
    ...jira,
    connection: {
      site, accountName: "Dev User", email, tokenKind, query,
      cloudId: tokenKind === "scoped" ? (cloudId ?? "11223344-a1b2-3b33-c444-def123456789") : null,
      createdAt: jira.connection?.createdAt ?? new Date().toISOString(), tokenStored: token !== "missing", tokenError: null,
    },
  };
  return { access: jiraAccess(), overview: jira };
}

const JIRA_TICKETS: JiraTicket[] = [
  { key: "DEMO-12", summary: "Cart total is rounded twice", issueType: "Bug", status: "In Progress", parentKey: "DEMO-1", parentSummary: "Checkout" },
  { key: "DEMO-19", summary: "Show approved entries in the JSON export, with notes, categories and the time that was added by hand", issueType: "Story", status: "In Review", parentKey: "DEMO-4", parentSummary: "Reporting" },
  { key: "DEMO-23", summary: "Review the onboarding guide", issueType: "Task", status: "To Do", parentKey: null, parentSummary: null },
  { key: "OPS-7", summary: "Renew certificates", issueType: null, status: "Done", parentKey: null, parentSummary: null },
];

function jiraTickets(query: string): JiraTickets {
  if (!query.trim()) jiraError("the ticket query cannot be used: it is empty");
  if (query.includes("broken")) {
    jiraError("Jira did not accept the ticket query (400). Try it in Jira's own issue search and correct it.");
  }
  if (jiraToken === "noscope") {
    jiraError("the token is missing the scope read:jira-work. Create a token that has it and replace this one.");
  }
  if (query.includes("none")) return { tickets: [], complete: true };
  if (query.includes("many")) {
    return {
      tickets: Array.from({ length: 200 }, (_, i) => ({ ...JIRA_TICKETS[i % 4], key: `DEMO-${400 - i}` })),
      complete: false,
    };
  }
  return { tickets: JIRA_TICKETS, complete: true };
}

// ----- Claude Code ----------------------------------------------------------------------

// Open the page with ?claude=signedOut, otherLogin, notInstalled, npm or unusable to see the
// other states. A path must end in \claude.exe, and one with "missing" in it does not exist.

const CLAUDE_EXE = "C:\\Users\\dev\\.local\\bin\\claude.exe";
let claudePath: string | null = null;
let claudeModel = "sonnet";

const CLAUDE_MESSAGES: Record<string, string> = {
  signedOut: "Run `claude` in a terminal once and sign in.",
  otherLogin:
    "Claude Code is set up with an API key or another provider, which is billed separately. Drafting only uses your Claude subscription.",
  notInstalled: "Claude Code is not installed. You can still choose tickets by hand.",
  npm: "Only the npm version of Claude Code was found (claude.cmd), and it cannot be started safely. Install the native version: run `claude install` in a terminal.",
  unusable: "The path to Claude Code cannot be used: there is no such file.",
};

function claudeOverview(): ClaudeOverview {
  const wanted = new URLSearchParams(location.search).get("claude") ?? "ready";
  const state = (wanted === "npm" ? "notInstalled" : wanted) as ClaudeState;
  const found = state !== "notInstalled" && state !== "unusable";
  return {
    state,
    message: CLAUDE_MESSAGES[wanted] ?? null,
    program: found ? (claudePath ?? CLAUDE_EXE) : null,
    version: found ? "2.1.351" : null,
    plan: state === "ready" ? "pro" : null,
    path: state === "unusable" ? "D:\\Old\\claude.exe" : claudePath,
    model: claudeModel,
    defaultModel: "sonnet",
  };
}

function setClaudeSettings(path: string, model: string): ClaudeOverview {
  const refuse = (message: string): never => {
    throw { kind: "invalid_input", message };
  };
  if (path && !/^[A-Z]:\\/i.test(path)) {
    refuse("The path to Claude Code cannot be used: enter the full path, for example C:\\Tools\\claude.exe.");
  }
  if (path && !/\\claude\.exe$/i.test(path)) refuse("The path to Claude Code cannot be used: the file must be claude.exe.");
  if (path.includes("missing")) refuse("The path to Claude Code cannot be used: there is no such file.");
  if (model && !/^[a-z0-9][-a-z0-9._:/@[\]]*$/i.test(model)) {
    refuse("The model name cannot be used. Enter an alias such as sonnet, or a full model name.");
  }
  claudePath = path || null;
  claudeModel = model || "sonnet";
  return claudeOverview();
}

// ----- dispatch -----------------------------------------------------------------------

function handle(cmd: string, args: Args): unknown {
  const date = (args?.date as string | undefined) ?? todayKey();
  switch (cmd) {
    // getVersion() of @tauri-apps/api. The browser has no app to ask, so not a real version.
    case "plugin:app|version":
      return "0.0.0-example";
    case "get_status":
      return status();
    case "start_tracking":
      running = { id: 99, startedAt: new Date().toISOString(), endedAt: null, lastHeartbeatAt: new Date().toISOString(), status: "active" };
      return running;
    case "stop_tracking": {
      const stopped = { ...running!, endedAt: new Date().toISOString(), status: "stopped" as const };
      running = null;
      return stopped;
    }
    case "take_recovered_sessions":
      return [];
    case "get_daily_dashboard":
      return dashboard(date);
    case "get_claude_overview":
      return claudeOverview();
    case "set_claude_settings":
      return setClaudeSettings(String(args!.path).trim(), String(args!.model).trim());
    case "prepare_worklog_draft":
    case "set_draft_titles":
    case "draft_with_claude":
    case "cancel_claude_draft":
    case "draft_without_claude":
    case "assign_draft_entries":
    case "close_worklog_draft":
    case "find_logged_time":
    case "post_worklogs":
    case "stop_posting":
    case "check_worklog":
    case "remove_worklog":
    case "get_worklog_marks":
      return handleDrafting(cmd, args!, () => jiraTickets(draftCase === "many" ? "many" : jira.connection!.query));
    case "get_privacy_settings":
      return privacy;
    case "set_title_mode":
      privacy = { ...privacy, titleMode: args!.mode as PrivacyPolicy["titleMode"] };
      return privacy;
    case "set_privacy_rule_enabled":
      privacy = { ...privacy, rules: privacy.rules.map((r) => (r.id === args!.id ? { ...r, enabled: Boolean(args!.enabled) } : r)) };
      return privacy;
    case "add_privacy_rule":
      privacy = {
        ...privacy,
        rules: [...privacy.rules, { id: Date.now(), matchKind: args!.matchKind, pattern: args!.pattern, action: args!.action, enabled: true } as PrivacyPolicy["rules"][number]],
      };
      return privacy;
    case "delete_privacy_rule":
      privacy = { ...privacy, rules: privacy.rules.filter((r) => r.id !== args!.id) };
      return privacy;
    case "get_day_review":
      return dayReview(date);
    case "allocation_history":
      return history(args!.allocationId as number);
    case "create_project":
    case "update_project":
    case "set_project_archived":
    case "delete_project":
    case "assign_project_repository":
    case "unassign_project_repository":
    case "add_project_alias":
    case "remove_project_alias":
      console.info("[mockTauri]", cmd, args);
      return projects;
    case "get_project_overview":
      return projects;
    case "get_window_context":
    case "set_activity_project":
      return windowContext(date);
    case "add_category_rule":
    case "set_category_rule_enabled":
    case "set_category_rule_category":
    case "remove_category_rule":
    case "add_starter_category_rules":
      console.info("[mockTauri]", cmd, args);
      return categoryRules(date);
    case "get_category_rules":
      return categoryRules(date);
    case "get_git_overview":
      return git;
    case "get_github_overview":
      return github;
    case "get_gitlab_overview":
      return gitlab;
    case "get_jira_overview":
      return jira;
    case "add_jira_connection": {
      const site = String(args!.site).trim().toLowerCase().replace(/^https:\/\//, "").split("/")[0];
      if (!site.endsWith(".atlassian.net")) {
        jiraError("the Jira site address cannot be used: enter the address that ends in .atlassian.net");
      }
      return jiraSaveToken(args!, site, String(args!.email).trim(), JIRA_QUERY);
    }
    case "replace_jira_token":
      return jiraSaveToken(args!, jira.connection!.site, jira.connection!.email, jira.connection!.query);
    case "remove_jira_connection":
      jira = { ...jira, connection: null };
      return jira;
    case "check_jira_access":
      return jiraAccess();
    case "list_jira_tickets":
      return jiraTickets(String(args!.query));
    case "set_jira_query":
      jira = { ...jira, connection: { ...jira.connection!, query: String(args!.query).trim() } };
      return jira;
    case "export_json":
      return {
        path: "C:\\Users\\dev\\Documents\\worklog.json", bytes: 18_432, dayCount: 1, sessionCount: 2, activityCount: 120,
        schemaVersion: args?.includeEntries ? (args?.includeActivity ? "1.2" : "1.1") : "1.0",
        entryCount: 1, draftCount: 1, changedCount: 0,
        eventCount: args?.includeEntries && args?.includeActivity ? 6 : 0,
      } satisfies ExportResult;
    case "choose_git_folder":
      return null;
    case "plugin:event|listen":
      listeners.set(++lastListener, { event: String(args!.event), callback: Number(args!.handler) });
      return lastListener;
    case "plugin:event|unlisten":
      listeners.delete(Number(args!.eventId));
      return null;
    default:
      if (/^(get|list)_/.test(cmd)) throw { kind: "mock", message: `The dev mock has no data for ${cmd}.` };
      // Changes succeed without effect; the reload shows the same fixture.
      console.info("[mockTauri]", cmd, args);
      return cmd.startsWith("accept_") || cmd.startsWith("reject_") || cmd.startsWith("split_") ? 1 : null;
  }
}

// ----- events ---------------------------------------------------------------------------

type Callback = (message: unknown) => void;
const callbacks = new Map<number, Callback>();
const listeners = new Map<number, { event: string; callback: number }>();
let lastListener = 0;

/** Sends an event to the page, from the browser console: `mockEmit("tracking://error", "…")`. */
function mockEmit(event: string, payload: unknown) {
  for (const [id, listener] of [...listeners]) {
    if (listener.event === event) callbacks.get(listener.callback)?.({ event, id, payload });
  }
}

export function installMockTauri() {
  let nextCallback = 1;
  const w = window as unknown as Record<string, unknown>;
  w.__TAURI_INTERNALS__ = {
    invoke: (cmd: string, args?: Args) =>
      new Promise((resolve, reject) => {
        window.setTimeout(() => {
          // A command that takes longer answers with a promise.
          new Promise((answer) => answer(handle(cmd, args))).then((value) => resolve(structuredClone(value)), reject);
        }, 120);
      }),
    transformCallback: (callback: Callback) => {
      callbacks.set(nextCallback, callback);
      return nextCallback++;
    },
    unregisterCallback: (id: number) => callbacks.delete(id),
    convertFileSrc: (path: string) => path,
    metadata: { currentWindow: { label: "main" }, currentWebview: { windowLabel: "main", label: "main" } },
  };
  w.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener: () => {} };
  w.mockEmit = mockEmit;
  console.info("[mockTauri] Using made-up fixture data; the real backend is not connected.");
}
