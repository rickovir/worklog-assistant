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

/** Shape of every rejected command. */
export interface CommandError {
  kind: string;
  message: string;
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
  takeRecoveredSessions: () => invoke<TrackingSession[]>("take_recovered_sessions"),
  getPrivacySettings: () => invoke<PrivacyPolicy>("get_privacy_settings"),
  setTitleMode: (mode: TitleCaptureMode) => invoke<PrivacyPolicy>("set_title_mode", { mode }),
  addPrivacyRule: (matchKind: MatchKind, pattern: string, action: PrivacyAction) =>
    invoke<PrivacyPolicy>("add_privacy_rule", { matchKind, pattern, action }),
  setPrivacyRuleEnabled: (id: number, enabled: boolean) =>
    invoke<PrivacyPolicy>("set_privacy_rule_enabled", { id, enabled }),
  deletePrivacyRule: (id: number) => invoke<PrivacyPolicy>("delete_privacy_rule", { id }),
};

export const events = {
  onActivityChanged: (handler: (status: TrackerStatus) => void): Promise<UnlistenFn> =>
    listen<TrackerStatus>("tracking://activity-changed", (e) => handler(e.payload)),
  onSessionLost: (handler: () => void): Promise<UnlistenFn> =>
    listen("tracking://session-lost", () => handler()),
  onError: (handler: (message: string) => void): Promise<UnlistenFn> =>
    listen<string>("tracking://error", (e) => handler(e.payload)),
};
