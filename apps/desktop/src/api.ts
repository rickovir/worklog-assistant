// Typed bindings for the Rust commands and events. All IPC goes through this module.
import { invoke } from "@tauri-apps/api/core";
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
export function errorMessage(err: unknown): string {
  if (typeof err === "object" && err !== null && "message" in err) {
    return String((err as CommandError).message);
  }
  return String(err);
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
   */
  exportJson: (startDate: string, endDate: string) =>
    invoke<ExportResult | null>("export_json", { startDate, endDate }),
  takeRecoveredSessions: () => invoke<TrackingSession[]>("take_recovered_sessions"),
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
};

export const events = {
  onActivityChanged: (handler: (status: TrackerStatus) => void): Promise<UnlistenFn> =>
    listen<TrackerStatus>("tracking://activity-changed", (e) => handler(e.payload)),
  onSessionLost: (handler: () => void): Promise<UnlistenFn> =>
    listen("tracking://session-lost", () => handler()),
  onError: (handler: (message: string) => void): Promise<UnlistenFn> =>
    listen<string>("tracking://error", (e) => handler(e.payload)),
};
