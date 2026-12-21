// Typed bindings for the Rust commands and events. All IPC goes through this module.
import { Channel, invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export type SessionStatus = "active" | "stopped" | "interrupted";
export type TitleState = "full" | "redacted" | "excluded" | "unavailable";
export type IdleReason = "inactivity" | "locked";
export type TitleCaptureMode = "full" | "redacted";
export type MatchKind = "process_name" | "executable_path" | "title_contains";
export type PrivacyAction = "exclude" | "redact_title";

/** UTC timestamps arrive as RFC 3339 strings. */
export type Timestamp = string;

export interface TrackingSession {
  id: number;
  startedAt: Timestamp;
  endedAt: Timestamp | null;
  lastHeartbeatAt: Timestamp;
  status: SessionStatus;
}

export interface ActivityDetails {
  pid: number | null;
  processName: string | null;
  executablePath: string | null;
  windowTitle: string | null;
  titleState: TitleState;
}

export interface Activity extends ActivityDetails {
  id: number;
  sessionId: number;
  startedAt: Timestamp;
  endedAt: Timestamp;
}

export interface IdlePeriod {
  id: number;
  sessionId: number;
  startedAt: Timestamp;
  endedAt: Timestamp;
  reason: IdleReason;
}

export type CurrentSegment =
  | { kind: "activity"; startedAt: Timestamp; details: ActivityDetails }
  | { kind: "idle"; startedAt: Timestamp; reason: IdleReason };

export interface TrackerStatus {
  session: TrackingSession | null;
  current: CurrentSegment | null;
}

export interface SessionTimeline {
  session: TrackingSession;
  activities: Activity[];
  idlePeriods: IdlePeriod[];
}

export interface PrivacyRule {
  id: number | null;
  matchKind: MatchKind;
  pattern: string;
  action: PrivacyAction;
  enabled: boolean;
}

export interface PrivacyPolicy {
  titleMode: TitleCaptureMode;
  rules: PrivacyRule[];
}

/** A local calendar day as a UTC window. `date` is "YYYY-MM-DD". */
export interface DayWindow {
  date: string;
  start: Timestamp;
  end: Timestamp;
}

/** Totals for one day, in milliseconds. */
export interface DailySummary {
  trackedMs: number;
  activeMs: number;
  idleMs: number;
  inactivityMs: number;
  lockedMs: number;
  unrecordedMs: number;
  sessionCount: number;
  interruptedCount: number;
}

export type AppKind = "application" | "excluded" | "unknown";

export interface AppUsage {
  key: string;
  kind: AppKind;
  name: string | null;
  executablePath: string | null;
  activeMs: number;
  share: number;
  activityCount: number;
}

export type TimelineEntry =
  | { kind: "activity"; startedAt: Timestamp; endedAt: Timestamp; durationMs: number; app: ActivityDetails }
  | { kind: "idle"; startedAt: Timestamp; endedAt: Timestamp; durationMs: number; reason: IdleReason }
  | { kind: "gap"; startedAt: Timestamp; endedAt: Timestamp; durationMs: number };

/** A session's part of one day. */
export interface DaySession {
  session: TrackingSession;
  startedAt: Timestamp;
  endedAt: Timestamp;
  startsBeforeDay: boolean;
  endsAfterDay: boolean;
  live: boolean;
  activeMs: number;
  idleMs: number;
  entries: TimelineEntry[];
}

export interface DailyDashboard {
  day: DayWindow;
  generatedAt: Timestamp;
  summary: DailySummary;
  apps: AppUsage[];
  sessions: DaySession[];
}

/** Result of a successful JSON export. */
export interface ExportResult {
  path: string;
  bytes: number;
  dayCount: number;
  sessionCount: number;
  activityCount: number;
  /** "1.0", "1.1" when approved entries were included, or "1.2" with your development activity too. */
  schemaVersion: string;
  /** Approved entries written (0 without entries). */
  entryCount: number;
  /** Entries still in draft in the exported days: counted, not written (0 without entries). */
  draftCount: number;
  /** Approved entries written with a change since you decided (0 without entries). */
  changedCount: number;
  /** Your development events written (0 unless schema 1.2). */
  eventCount: number;
}

/** Shape of every rejected command. */
export interface CommandError {
  kind: string;
  message: string;
}

// ----- Local Git collector (ADR-0013) -------------------------------------------------

export type GitRepositoryState = "ok" | "unreadable" | "failed" | "excluded" | "missing";

export interface GitExecutable {
  path: string | null;
  version: string | null;
  error: string | null;
}

export interface GitIdentity {
  email: string;
  enabled: boolean;
  sources: string[];
  userAdded: boolean;
}

export interface GitRepository {
  path: string;
  cloneId: string | null;
  state: GitRepositoryState;
  errorCode: string | null;
  errorDetail: string | null;
  head: string | null;
  worktreeCount: number;
  commitsAdded: number;
  lastSyncAt: Timestamp;
  lastOkAt: Timestamp | null;
  manual: boolean;
}

export interface GitOverview {
  git: GitExecutable;
  scanRoots: string[];
  manualRepositories: string[];
  identities: GitIdentity[];
  repositories: GitRepository[];
}

export interface GitSyncSummary {
  status: "ok" | "partial" | "failed";
  repositories: number;
  failed: number;
  commitsFound: number;
  revisionsAdded: number;
  scanTruncated: boolean;
  missingRoots: string[];
  overview: GitOverview;
}

// ----- GitHub connector (ADR-0015) --------------------------------------------------

export type SyncStatus = "ok" | "partial" | "failed";

export interface GitHubRepository {
  fullName: string;
  excluded: boolean;
  status: SyncStatus | null;
  errorCode: string | null;
  errorDetail: string | null;
  lastSyncAt: Timestamp | null;
  lastOkAt: Timestamp | null;
  pullRequestsSeen: number;
  itemsRecorded: number;
}

export interface GitHubConnection {
  sourceId: number;
  login: string | null;
  userId: number | null;
  createdAt: Timestamp;
  tokenStored: boolean;
  tokenError: string | null;
  repositories: GitHubRepository[];
}

export interface GitHubOverview {
  connections: GitHubConnection[];
  localRepositories: string[];
  storeOwnBodies: boolean;
}

export interface GitHubTokenResult {
  login: string;
  warnings: string[];
  expires: string | null;
  overview: GitHubOverview;
}

export interface VisibleRepositories {
  repositories: { fullName: string; private: boolean; fork: boolean; selected: boolean }[];
  complete: boolean;
}

export interface EndpointCheck {
  endpoint: string;
  purpose: string;
  allowed: boolean;
  acceptedPermissions: string | null;
  errorCode: string | null;
  errorDetail: string | null;
}

export interface GitHubRepositorySync {
  fullName: string;
  status: SyncStatus;
  errorCode: string | null;
  errorDetail: string | null;
  pullRequestsSeen: number;
  pullRequestsKept: number;
  itemsRecorded: number;
  revisionsAdded: number;
  itemsSkipped: number;
  markedNotSeen: number;
}

export interface GitHubSyncSummary {
  status: SyncStatus;
  errorCode: string | null;
  errorDetail: string | null;
  repositories: GitHubRepositorySync[];
  requests: number;
  rateLimitRemaining: number | null;
  overview: GitHubOverview;
}

// ----- GitLab Self-Managed connector (ADR-0016) -------------------------------------

export interface GitLabProject {
  path: string;
  excluded: boolean;
  status: SyncStatus | null;
  errorCode: string | null;
  errorDetail: string | null;
  lastSyncAt: string | null;
  mergeRequestsSeen: number;
  itemsRecorded: number;
}

export interface GitLabConnection {
  sourceId: number;
  instance: string;
  baseUrl: string | null;
  username: string | null;
  userId: number | null;
  createdAt: string;
  tokenStored: boolean;
  tokenError: string | null;
  projects: GitLabProject[];
  localProjects: string[];
}

export interface GitLabOverview {
  connections: GitLabConnection[];
  storeOwnBodies: boolean;
}

export interface GitLabTokenResult {
  username: string;
  warnings: string[];
  scopes: string[] | null;
  expires: string | null;
  version: string | null;
  overview: GitLabOverview;
}

export interface VisibleGitLabProjects {
  projects: { path: string; archived: boolean; selected: boolean }[];
  complete: boolean;
}

export interface GitLabEndpointCheck {
  endpoint: string;
  purpose: string;
  allowed: boolean;
  errorCode: string | null;
  errorDetail: string | null;
}

export interface GitLabProjectSync {
  path: string;
  status: SyncStatus;
  errorCode: string | null;
  errorDetail: string | null;
  mergeRequestsSeen: number;
  mergeRequestsKept: number;
  itemsRecorded: number;
  revisionsAdded: number;
  itemsSkipped: number;
  markedNotSeen: number;
  approvalsWithoutTime: number;
  approvalsUnavailable: number;
}

export interface GitLabSyncSummary {
  status: SyncStatus;
  errorCode: string | null;
  errorDetail: string | null;
  projects: GitLabProjectSync[];
  requests: number;
  rateLimitRemaining: number | null;
  gitlabVersion: string | null;
  approvalHistory: boolean;
  overview: GitLabOverview;
}

// ----- Jira Cloud connection (ADR-0022) ----------------------------------------------

/** How the API token was created: with scopes (recommended) or without. */
export type JiraTokenKind = "scoped" | "classic";

export interface JiraConnection {
  /** `your-site.atlassian.net`. */
  site: string;
  /** May be empty. */
  accountName: string;
  email: string;
  tokenKind: JiraTokenKind;
  cloudId: string | null;
  /** Ticket query (JQL). */
  query: string;
  createdAt: string;
  tokenStored: boolean;
  tokenError: string | null;
}

export interface JiraOverview {
  connection: JiraConnection | null;
  defaultQuery: string;
  ticketLimit: number;
}

export interface JiraEndpointCheck {
  endpoint: string;
  purpose: string;
  allowed: boolean;
  errorCode: string | null;
  errorDetail: string | null;
}

export interface JiraAccess {
  accountName: string;
  /** `null` when it could not be read. */
  timeTracking: boolean | null;
  endpoints: JiraEndpointCheck[];
  warnings: string[];
}

export interface JiraTokenResult {
  access: JiraAccess;
  overview: JiraOverview;
}

export interface JiraTicket {
  key: string;
  summary: string;
  issueType: string | null;
  status: string | null;
  parentKey: string | null;
  parentSummary: string | null;
}

export interface JiraTickets {
  tickets: JiraTicket[];
  /** `false` when the query matches more tickets than are listed. */
  complete: boolean;
}

// ----- Projects (ADR-0014) -----------------------------------------------------------

export type AliasKind = "name" | "folder" | "title_keyword";

export type RepositoryKey =
  | { type: "remote"; host: string; port: number | null; path: string }
  | { type: "localOnly"; cloneId: string };

export type ProjectSuggestion =
  | { type: "none" }
  | { type: "one"; projectId: number; alias: string }
  | { type: "ambiguous"; projectIds: number[] };

export interface ProjectRepository {
  key: RepositoryKey;
  label: string;
  hostKind: "github" | "gitlab" | "remote" | "local";
  projectId: number | null;
  excluded: boolean;
  clones: { path: string; excluded: boolean }[];
  commits: number;
  sharesHistoryWith: string[];
  suggestion: ProjectSuggestion;
}

export interface ProjectAliasView {
  id: number;
  kind: AliasKind;
  value: string;
}

export interface Project {
  id: number;
  name: string;
  description: string | null;
  createdAt: Timestamp;
  archivedAt: Timestamp | null;
  aliases: ProjectAliasView[];
  evidenceCount: number;
}

export type ProjectConflict =
  | { type: "clone"; path: string; projectIds: number[] }
  | { type: "alias"; aliasKind: AliasKind; value: string; projectIds: number[] };

export interface ProjectOverview {
  projects: Project[];
  repositories: ProjectRepository[];
  conflicts: ProjectConflict[];
  ambiguousCount: number;
  unresolvedCount: number;
}

/** One repository name found in a window title (ADR-0017). */
export interface ContextHit {
  repository: string;
  matched: string;
  strong: boolean;
}

export type ContextStatus = "resolved" | "ambiguous" | "unresolved";
export type ContextBasis = "manual" | "repository" | "folderAlias" | "titleKeyword";

/** One activity with the project its process name and title point at. */
export interface ActivityContext {
  activityId: number;
  startedAt: Timestamp;
  endedAt: Timestamp;
  seconds: number;
  processName: string | null;
  windowTitle: string | null;
  titleState: TitleState;
  status: ContextStatus;
  projectId: number | null;
  projectIds: number[];
  repository: string | null;
  basis: ContextBasis | null;
  explanation: string;
  hits: ContextHit[];
}

export interface WindowContextDay {
  date: string;
  activities: ActivityContext[];
  resolvedSeconds: number;
  ambiguousSeconds: number;
  unresolvedSeconds: number;
}

/** Activity categories (ADR-0018). `unclassified` is never the target of a rule. */
export type ActivityCategory =
  | "development"
  | "meeting_discussion"
  | "research_documentation"
  | "review_testing"
  | "planning_coordination"
  | "other_work"
  | "unclassified";

export type RuleMatchKind = "process_name" | "title_keyword";

export interface CategoryRule {
  id: number;
  pattern: { kind: RuleMatchKind; value: string; key: string };
  category: ActivityCategory;
  enabled: boolean;
  origin: "user" | "starter";
}

export interface CategoryDay {
  date: string;
  /** Milliseconds per category a rule can suggest, including zeros. */
  categories: { category: ActivityCategory; ms: number }[];
  conflictSeconds: number;
  unclassifiedSeconds: number;
  excludedSeconds: number;
  activitySeconds: number;
  idleSeconds: number;
  /** Milliseconds each enabled rule matched. */
  ruleSeconds: { ruleId: number; ms: number }[];
  conflicts: {
    activityId: number;
    processName: string | null;
    windowTitle: string | null;
    titleState: TitleState;
    seconds: number;
    categories: ActivityCategory[];
    ruleIds: number[];
  }[];
  unclassifiedApps: { processName: string | null; seconds: number }[];
}

export interface CategoryRulesView {
  rules: CategoryRule[];
  missingStarterRules: number;
  day: CategoryDay;
}

/** Day review (ADR-0018, Stages 9.3–9.5). Suggestions are computed when read. */
export type Confidence = "unresolved" | "low" | "medium" | "high" | "setByYou";

export type SuggestedProject =
  | { status: "resolved"; project: number }
  | { status: "ambiguous"; projects: number[] }
  | { status: "unresolved" };

export type SuggestedCategory =
  | { status: "suggested"; category: ActivityCategory }
  | { status: "conflict"; categories: ActivityCategory[] }
  | { status: "unclassified" };

/** Structured explanation codes; never contain window titles. */
export type Explanation = { code: string } & Record<string, unknown>;

export interface Suggestion {
  suggestionId: string;
  project: SuggestedProject;
  category: SuggestedCategory;
  start: Timestamp;
  end: Timestamp;
  durationMs: number;
  members: { activityId: number; sessionId: number; start: Timestamp; end: Timestamp; durationMs: number }[];
  interleaved: { activeMs: number; idleMs: number; unobservedMs: number };
  switchesPerHour: number;
  fragmented: boolean;
  evidence: string[];
  confidence: { project: Confidence; category: Confidence; overall: Confidence };
  explanation: Explanation[];
  openSession: boolean;
  /** You rejected it; its time stays unallocated. */
  rejected: boolean;
}

/** Stage 9.4: your worklog decisions. */
export type RowRef = { kind: "activity"; id: number } | { kind: "idle"; id: number };
export interface Slice {
  source: RowRef;
  start: Timestamp;
  end: Timestamp;
}
export type SliceReading =
  | { kind: "activity"; project: SuggestedProject; category: SuggestedCategory; evidence: string[] }
  | { kind: "idle"; reason: IdleReason }
  | { kind: "missing" }
  | { kind: "outsideRow" };
export type AllocationStatus = "draft" | "approved" | "rejected";
export type AllocationOrigin = "suggestion" | "suggestion_edited" | "manual" | "unobserved_manual";
export interface Allocation {
  id: number;
  localDate: string;
  timeZone: string;
  utcOffsetMinutes: number;
  project: number | null;
  category: ActivityCategory | null;
  note: string | null;
  status: AllocationStatus;
  origin: AllocationOrigin;
  suggestionId: string | null;
  slices: Slice[];
  unobserved: { start: Timestamp; end: Timestamp } | null;
  evidence: string[];
  basis: { engineVersion: number; evidenceAvailable: boolean; slices: { slice: Slice; reading: SliceReading }[] };
  engineVersion: number;
  createdAt: Timestamp;
  updatedAt: Timestamp;
  approvedAt: Timestamp | null;
}
export type AllocationChange =
  | { code: "sliceMissing"; slice: Slice }
  | { code: "sliceOutsideRow"; slice: Slice }
  | { code: "projectChanged"; slice: Slice; before: SuggestedProject; after: SuggestedProject }
  | { code: "categoryChanged"; slice: Slice; before: SuggestedCategory; after: SuggestedCategory }
  | { code: "evidenceMissing"; uid: string }
  | { code: "evidenceNotSeenUpstream"; uid: string }
  | { code: "evidenceUnavailable" };
export interface AllocationView {
  allocation: Allocation;
  observedMs: number;
  unobservedMs: number;
  changes: AllocationChange[];
  orphaned: boolean;
}

export interface DayReview {
  date: string;
  engineVersion: number;
  ledger: Record<string, unknown>;
  observedSpan: { start: Timestamp; end: Timestamp; unobservedMs: number } | null;
  anomalyCount: number;
  totals: {
    suggestedMs: number;
    excludedMs: number;
    idleMs: number;
    liveTailMs: number;
    allocatedActivityMs: number;
    allocatedIdleMs: number;
    /** Never part of observed time. */
    unobservedManualMs: number;
  };
  suggestions: Suggestion[];
  idle: { idlePeriodId: number; sessionId: number; start: Timestamp; end: Timestamp; durationMs: number; reason: string }[];
  excluded: { activityId: number; sessionId: number; start: Timestamp; end: Timestamp; durationMs: number }[];
  markers: {
    uid: string;
    kind: string;
    occurredAt: Timestamp;
    project: number | null;
    upstreamPresent: boolean;
    suggestionIds: string[];
  }[];
  evidenceAvailable: boolean;
  allocations: AllocationView[];
}

/** Stage 9.6: one audit event of an entry. Snapshots hold ids, times and codes only. */
export type AllocationAction =
  | "create"
  | "edit"
  | "split"
  | "merge"
  | "approve"
  | "reject"
  | "reopen"
  | "delete_draft";
export interface AllocationEvent {
  id: number;
  allocationId: number;
  relatedIds: number[];
  at: Timestamp;
  action: AllocationAction;
  /** An allocation snapshot; for a merge `{ target, merged: [...] }`. */
  before: unknown;
  /** An allocation snapshot; for a split `{ kept, new }`. */
  after: unknown;
}
export type SplitRequest = { kind: "at"; at: Timestamp } | { kind: "slices"; slices: Slice[] };

export function errorMessage(err: unknown): string {
  if (typeof err === "object" && err !== null && "message" in err) {
    return String((err as CommandError).message);
  }
  return String(err);
}

export type ClaudeState = "ready" | "signedOut" | "otherLogin" | "notInstalled" | "unusable";

/** Claude Code as found on this computer, and your settings for it (ADR-0022). */
export interface ClaudeOverview {
  state: ClaudeState;
  /** What to do, unless it is ready. */
  message: string | null;
  /** The program in use. */
  program: string | null;
  version: string | null;
  /** "pro", "max", … when Claude Code reports it. */
  plan: string | null;
  /** The path you set; null looks for it. */
  path: string | null;
  model: string;
  defaultModel: string;
}

// ----- Log to Jira (ADR-0022) ----------------------------------------------------------

export interface DraftTicket {
  key: string;
  summary: string;
  issueType: string | null;
  status: string | null;
  parent: { key: string; summary: string } | null;
}

/** An approved entry, to recognise it by. */
export interface DraftEntry {
  id: number;
  date: string;
  /** Clock time in the entry's own UTC offset, "09:02". */
  startTime: string | null;
  approvedMs: number;
  /** Time you added in it. */
  addedMs: number;
  project: string | null;
  category: ActivityCategory | null;
  note: string | null;
}

export interface DayTotals {
  date: string;
  approvedMs: number;
  draftCount: number;
}

/** The text for Claude. `id` names exactly this text in later calls. */
export interface DraftInput {
  id: number;
  /** Exactly what is sent; null when there is a `problem`. */
  json: string | null;
  problem: string | null;
  /** Commit and request titles in it. */
  developmentCount: number;
}

/** An approved entry that is logged already, or may be, and so is not in the draft. */
export interface LoggedEntry extends DraftEntry {
  ticketKey: string;
  /** `false` while its outcome is unknown. */
  confirmed: boolean;
}

export interface PreparedDraft {
  input: DraftInput;
  entries: DraftEntry[];
  logged: LoggedEntry[];
  /** Every day of the range. */
  days: DayTotals[];
  tickets: DraftTicket[];
  /** `false` when the saved query matches more tickets than are listed. */
  ticketsComplete: boolean;
  /** Keys your work names that Jira does not show to your account. */
  ticketsNotFound: string[];
}

/** One worklog: one ticket on one day. */
export interface DraftRow {
  date: string;
  ticketKey: string;
  entryIds: number[];
  /** As Jira gets it: "2026-01-05T09:02:00.000+0700". */
  started: string;
  /** Time to post, rounded to the minute. */
  seconds: number;
  activeMs: number;
  idleMs: number;
  addedMs: number;
  comment: string;
  /** Claude's; null when a known key or you chose the ticket. */
  confidence: "high" | "medium" | "low" | null;
  reason: string | null;
  /** Every entry's work names this ticket and no other. */
  knownKey: boolean;
  /** `false` under one minute. */
  canPost: boolean;
}

export interface UnmatchedEntry {
  entryId: number;
  reason:
    | { code: "noMatch"; reason: string }
    | { code: "missing" }
    | { code: "ticketNotListed"; ticketKey: string }
    | { code: "knownKeyNotListed"; ticketKey: string }
    | { code: "noKnownKey" }
    | { code: "severalKnownKeys"; ticketKeys: string[] };
}

/** What the app's checks changed in Claude's answer. */
export type DraftWarning =
  | { code: "unknownEntries"; count: number }
  | { code: "repeatedEntries"; entryIds: number[] }
  | { code: "knownKeyWins"; entryId: number; ticketKey: string; suggested: string }
  | { code: "commentCut"; date: string; ticketKey: string };

export interface WorklogDraft {
  rows: DraftRow[];
  unmatched: UnmatchedEntry[];
  warnings: DraftWarning[];
  days: DayTotals[];
}

export interface DraftFailure {
  status: "failed";
  reason: "cancelled" | "busy" | "usageLimit" | "notReady" | "noDraft";
  message: string;
}

export type DraftOutcome = { status: "ready"; draft: WorklogDraft } | DraftFailure;

/** A comment, with the row it belongs to. */
export interface RowComment {
  date: string;
  ticketKey: string;
  comment: string;
}

/**
 * `failed` is not in Jira, `unknown` perhaps, `notSent` was never sent. `removed` was in Jira
 * and is gone; only checking and removing answer it.
 */
export type WorklogState = "posted" | "failed" | "unknown" | "notSent" | "removed";

/** The result of one row. */
export interface PostedRow {
  date: string;
  ticketKey: string;
  state: WorklogState;
  /** Why, unless it was posted. */
  message: string | null;
  /** For `checkWorklog`; null when it was not saved. */
  worklogId: number | null;
}

export interface CheckedWorklog {
  state: WorklogState;
  message: string | null;
}

/** Time you already have on a ticket on a day. */
export interface LoggedTime {
  date: string;
  ticketKey: string;
  seconds: number;
}

/** Where an entry is logged. */
export interface WorklogMark {
  entryId: number;
  worklogId: number;
  ticketKey: string;
  /** `false` while its outcome is unknown. */
  confirmed: boolean;
  /** It was in Jira, and its removal was not confirmed. */
  removing: boolean;
  /** The entry was reopened or changed since. */
  changed: boolean;
  /** Where the worklog went, for which day, and the time sent. */
  site: string;
  date: string;
  seconds: number;
  /** Entries in this worklog, also those that are gone since. */
  entryCount: number;
}

export const api = {
  startTracking: () => invoke<TrackingSession>("start_tracking"),
  stopTracking: () => invoke<TrackingSession>("stop_tracking"),
  getStatus: () => invoke<TrackerStatus>("get_status"),
  listSessions: (limit?: number) => invoke<TrackingSession[]>("list_sessions", { limit }),
  getSessionTimeline: (sessionId: number) =>
    invoke<SessionTimeline>("get_session_timeline", { sessionId }),
  /** `date` is a local calendar date, "YYYY-MM-DD". */
  getDailyDashboard: (date: string) => invoke<DailyDashboard>("get_daily_dashboard", { date }),
  /**
   * Exports local dates `startDate..=endDate` ("YYYY-MM-DD", at most 31 days) to a JSON
   * file chosen in the native Save dialog. Resolves to `null` when the dialog is cancelled.
   * With `includeEntries` the file also holds your approved entries (schema 1.1);
   * without it the file is schema 1.0. With `includeActivity` as well it also holds your
   * development activity: commits, pull/merge requests, reviews, approvals and comments
   * (schema 1.2). `includeActivity` without `includeEntries` changes nothing.
   */
  exportJson: (startDate: string, endDate: string, includeEntries: boolean, includeActivity: boolean) =>
    invoke<ExportResult | null>("export_json", { startDate, endDate, includeEntries, includeActivity }),
  takeRecoveredSessions: () => invoke<TrackingSession[]>("take_recovered_sessions"),
  /** Starts claude.exe to ask for its version and login; calls no model. */
  getClaudeOverview: () => invoke<ClaudeOverview>("get_claude_overview"),
  /** Empty text means the default. */
  setClaudeSettings: (path: string, model: string) =>
    invoke<ClaudeOverview>("set_claude_settings", { path, model }),
  /** Reads approved entries (at most 31 days) and fetches your tickets. Sends nothing to Claude. */
  prepareWorklogDraft: (startDate: string, endDate: string, includeTitles: boolean) =>
    invoke<PreparedDraft>("prepare_worklog_draft", { startDate, endDate, includeTitles }),
  /** Writes the text for Claude again, under a new id. */
  setDraftTitles: (id: number, includeTitles: boolean) =>
    invoke<DraftInput>("set_draft_titles", { id, includeTitles }),
  /** Sends the text with this id to Claude; takes up to two minutes. */
  draftWithClaude: (id: number) => invoke<DraftOutcome>("draft_with_claude", { id }),
  /** `false` when nothing was running. */
  cancelClaudeDraft: () => invoke<boolean>("cancel_claude_draft"),
  /** From known ticket keys only. Ends a Claude run that is still going. */
  draftWithoutClaude: (id: number) => invoke<WorklogDraft>("draft_without_claude", { id }),
  assignDraftEntries: (id: number, entryIds: number[], ticketKey: string, comments: RowComment[]) =>
    invoke<WorklogDraft>("assign_draft_entries", { id, entryIds, ticketKey, comments }),
  closeWorklogDraft: (id: number) => invoke<void>("close_worklog_draft", { id }),
  /** Time you already have in Jira on the tickets and days of these rows. Only reads. */
  findLoggedTime: (id: number, rows: RowComment[]) => invoke<LoggedTime[]>("find_logged_time", { id, rows }),
  /** Posts rows of the draft to Jira, one at a time; `onResult` gets each result as it comes. */
  postWorklogs: (id: number, rows: RowComment[], report: (row: PostedRow) => void) => {
    const onResult = new Channel<PostedRow>();
    onResult.onmessage = report;
    return invoke<PostedRow[]>("post_worklogs", { id, rows, onResult });
  },
  /** Ends posting after the worklog that is being sent. */
  stopPosting: () => invoke<void>("stop_posting"),
  /** Looks in Jira for a worklog whose posting or removal was not confirmed. */
  checkWorklog: (worklogId: number) => invoke<CheckedWorklog>("check_worklog", { worklogId }),
  /** Removes a worklog the app posted from Jira. Rejects when nothing was removed. */
  removeWorklog: (worklogId: number) => invoke<CheckedWorklog>("remove_worklog", { worklogId }),
  /** Where these entries are logged; does not ask Jira. */
  getWorklogMarks: (entryIds: number[]) => invoke<WorklogMark[]>("get_worklog_marks", { entryIds }),
  getPrivacySettings: () => invoke<PrivacyPolicy>("get_privacy_settings"),
  setTitleMode: (mode: TitleCaptureMode) => invoke<PrivacyPolicy>("set_title_mode", { mode }),
  addPrivacyRule: (matchKind: MatchKind, pattern: string, action: PrivacyAction) =>
    invoke<PrivacyPolicy>("add_privacy_rule", { matchKind, pattern, action }),
  setPrivacyRuleEnabled: (id: number, enabled: boolean) =>
    invoke<PrivacyPolicy>("set_privacy_rule_enabled", { id, enabled }),
  deletePrivacyRule: (id: number) => invoke<PrivacyPolicy>("delete_privacy_rule", { id }),
  getGitOverview: () => invoke<GitOverview>("get_git_overview"),
  chooseGitFolder: () => invoke<string | null>("choose_git_folder"),
  addGitScanRoot: (path: string) => invoke<GitOverview>("add_git_scan_root", { path }),
  removeGitScanRoot: (path: string) => invoke<GitOverview>("remove_git_scan_root", { path }),
  addGitRepository: (path: string) => invoke<GitOverview>("add_git_repository", { path }),
  removeGitRepository: (path: string) => invoke<GitOverview>("remove_git_repository", { path }),
  excludeGitRepository: (cloneId: string) => invoke<GitOverview>("exclude_git_repository", { cloneId }),
  forgetGitRepository: (path: string, cloneId: string | null) =>
    invoke<GitOverview>("forget_git_repository", { path, cloneId }),
  addGitIdentity: (email: string) => invoke<GitOverview>("add_git_identity", { email }),
  addGitHubNoReplyIdentity: (userId: number, login: string) =>
    invoke<GitOverview>("add_github_noreply_identity", { userId, login }),
  setGitIdentityEnabled: (email: string, enabled: boolean) =>
    invoke<GitOverview>("set_git_identity_enabled", { email, enabled }),
  removeGitIdentity: (email: string) => invoke<GitOverview>("remove_git_identity", { email }),
  syncGitNow: () => invoke<GitSyncSummary>("sync_git_now"),
  getGitHubOverview: () => invoke<GitHubOverview>("get_github_overview"),
  addGitHubConnection: (token: string) => invoke<GitHubTokenResult>("add_github_connection", { token }),
  replaceGitHubToken: (sourceId: number, token: string) =>
    invoke<GitHubTokenResult>("replace_github_token", { sourceId, token }),
  removeGitHubConnection: (sourceId: number) => invoke<GitHubOverview>("remove_github_connection", { sourceId }),
  listGitHubRepositories: (sourceId: number) =>
    invoke<VisibleRepositories>("list_github_repositories", { sourceId }),
  setGitHubRepositorySelected: (sourceId: number, fullName: string, selected: boolean) =>
    invoke<GitHubOverview>("set_github_repository_selected", { sourceId, fullName, selected }),
  checkGitHubAccess: (sourceId: number, fullName: string) =>
    invoke<EndpointCheck[]>("check_github_access", { sourceId, fullName }),
  syncGitHubNow: (sourceId: number) => invoke<GitHubSyncSummary>("sync_github_now", { sourceId }),
  getGitLabOverview: () => invoke<GitLabOverview>("get_gitlab_overview"),
  addGitLabConnection: (baseUrl: string, token: string) =>
    invoke<GitLabTokenResult>("add_gitlab_connection", { baseUrl, token }),
  replaceGitLabToken: (sourceId: number, token: string) =>
    invoke<GitLabTokenResult>("replace_gitlab_token", { sourceId, token }),
  removeGitLabConnection: (sourceId: number) => invoke<GitLabOverview>("remove_gitlab_connection", { sourceId }),
  listGitLabProjects: (sourceId: number) => invoke<VisibleGitLabProjects>("list_gitlab_projects", { sourceId }),
  setGitLabProjectSelected: (sourceId: number, path: string, selected: boolean) =>
    invoke<GitLabOverview>("set_gitlab_project_selected", { sourceId, path, selected }),
  checkGitLabAccess: (sourceId: number, path: string) =>
    invoke<GitLabEndpointCheck[]>("check_gitlab_access", { sourceId, path }),
  syncGitLabNow: (sourceId: number) => invoke<GitLabSyncSummary>("sync_gitlab_now", { sourceId }),
  getJiraOverview: () => invoke<JiraOverview>("get_jira_overview"),
  addJiraConnection: (site: string, email: string, token: string, tokenKind: JiraTokenKind, cloudId: string | null) =>
    invoke<JiraTokenResult>("add_jira_connection", { site, email, token, tokenKind, cloudId }),
  replaceJiraToken: (token: string, tokenKind: JiraTokenKind, cloudId: string | null) =>
    invoke<JiraTokenResult>("replace_jira_token", { token, tokenKind, cloudId }),
  removeJiraConnection: () => invoke<JiraOverview>("remove_jira_connection"),
  checkJiraAccess: () => invoke<JiraAccess>("check_jira_access"),
  /** Tickets found by `query`; nothing is saved. */
  listJiraTickets: (query: string) => invoke<JiraTickets>("list_jira_tickets", { query }),
  setJiraQuery: (query: string) => invoke<JiraOverview>("set_jira_query", { query }),
  getProjectOverview: () => invoke<ProjectOverview>("get_project_overview"),
  createProject: (name: string, description: string | null) =>
    invoke<ProjectOverview>("create_project", { name, description }),
  updateProject: (projectId: number, name: string, description: string | null) =>
    invoke<ProjectOverview>("update_project", { projectId, name, description }),
  setProjectArchived: (projectId: number, archived: boolean) =>
    invoke<ProjectOverview>("set_project_archived", { projectId, archived }),
  deleteProject: (projectId: number) => invoke<ProjectOverview>("delete_project", { projectId }),
  assignProjectRepository: (projectId: number, repository: RepositoryKey) =>
    invoke<ProjectOverview>("assign_project_repository", { projectId, repository }),
  unassignProjectRepository: (projectId: number, repository: RepositoryKey) =>
    invoke<ProjectOverview>("unassign_project_repository", { projectId, repository }),
  addProjectAlias: (projectId: number, kind: AliasKind, value: string) =>
    invoke<ProjectOverview>("add_project_alias", { projectId, kind, value }),
  removeProjectAlias: (aliasId: number) => invoke<ProjectOverview>("remove_project_alias", { aliasId }),
  getWindowContext: (date: string) => invoke<WindowContextDay>("get_window_context", { date }),
  setActivityProject: (date: string, activityId: number, projectId: number | null) =>
    invoke<WindowContextDay>("set_activity_project", { date, activityId, projectId }),
  getCategoryRules: (date: string) => invoke<CategoryRulesView>("get_category_rules", { date }),
  addCategoryRule: (date: string, kind: RuleMatchKind, pattern: string, category: ActivityCategory) =>
    invoke<CategoryRulesView>("add_category_rule", { date, kind, pattern, category }),
  setCategoryRuleEnabled: (date: string, ruleId: number, enabled: boolean) =>
    invoke<CategoryRulesView>("set_category_rule_enabled", { date, ruleId, enabled }),
  setCategoryRuleCategory: (date: string, ruleId: number, category: ActivityCategory) =>
    invoke<CategoryRulesView>("set_category_rule_category", { date, ruleId, category }),
  removeCategoryRule: (date: string, ruleId: number) =>
    invoke<CategoryRulesView>("remove_category_rule", { date, ruleId }),
  addStarterCategoryRules: (date: string) => invoke<CategoryRulesView>("add_starter_category_rules", { date }),
  getDayReview: (date: string) => invoke<DayReview>("get_day_review", { date }),
  /** Accepts a suggestion as a draft entry; `projectId` picks one of several candidates. */
  acceptSuggestion: (date: string, suggestionId: string, projectId: number | null = null) =>
    invoke<number>("accept_suggestion", { date, suggestionId, projectId }),
  /** Rejects a suggestion; its time stays unallocated. */
  rejectSuggestion: (date: string, suggestionId: string) =>
    invoke<number>("reject_suggestion", { date, suggestionId }),
  /** Deletes a draft or rejected entry (undo). Approved entries are refused. */
  deleteAllocation: (allocationId: number) => invoke<void>("delete_allocation", { allocationId }),
  /** Sets a draft's project, category and note (all three; `null` clears one). */
  editAllocation: (
    allocationId: number,
    projectId: number | null,
    category: ActivityCategory | null,
    note: string | null,
  ) => invoke<void>("edit_allocation", { allocationId, projectId, category, note }),
  /** Splits a draft at a time or by chosen ranges; resolves to the new entry's id. */
  splitAllocation: (allocationId: number, split: SplitRequest) =>
    invoke<number>("split_allocation", { allocationId, split }),
  /** Merges drafts of the same day into `targetId`. */
  mergeAllocations: (targetId: number, otherIds: number[]) =>
    invoke<void>("merge_allocations", { targetId, otherIds }),
  /** Approves drafts: all of them or none. */
  approveAllocations: (allocationIds: number[]) => invoke<void>("approve_allocations", { allocationIds }),
  /** Reopens an approved or rejected entry as a draft. */
  reopenAllocation: (allocationId: number) => invoke<void>("reopen_allocation", { allocationId }),
  /** Rejects a draft: its time returns to the suggestions. */
  rejectAllocation: (allocationId: number) => invoke<void>("reject_allocation", { allocationId }),
  allocationHistory: (allocationId: number) => invoke<AllocationEvent[]>("allocation_history", { allocationId }),
  /** A draft from chosen activity or idle ranges; the backend reads them against the stored rows. */
  allocateTime: (
    date: string,
    slices: Slice[],
    projectId: number | null,
    category: ActivityCategory | null,
    note: string | null,
  ) => invoke<number>("allocate_time", { date, slices, projectId, category, note }),
  /** Time that was not observed; always reported apart from observed time. */
  addUnobservedTime: (
    date: string,
    start: Timestamp,
    end: Timestamp,
    projectId: number | null,
    category: ActivityCategory | null,
    note: string | null,
  ) => invoke<number>("add_unobserved_time", { date, start, end, projectId, category, note }),
};

export const events = {
  onActivityChanged: (handler: (status: TrackerStatus) => void): Promise<UnlistenFn> =>
    listen<TrackerStatus>("tracking://activity-changed", (e) => handler(e.payload)),
  onSessionLost: (handler: () => void): Promise<UnlistenFn> =>
    listen("tracking://session-lost", () => handler()),
  onError: (handler: (message: string) => void): Promise<UnlistenFn> =>
    listen<string>("tracking://error", (e) => handler(e.payload)),
};
