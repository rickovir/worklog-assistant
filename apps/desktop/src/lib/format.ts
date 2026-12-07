// Display helpers. Day boundaries are computed by the backend (ADR-0006); the frontend
// only works with local "YYYY-MM-DD" date keys and formats timestamps for display.
import type { ActivityDetails, AppUsage, IdleReason } from "../api";

/** "6h 12m", "12m", "45s". */
export function formatDuration(ms: number): string {
  const seconds = Math.max(0, Math.round(ms / 1000));
  const h = Math.floor(seconds / 3600);
  const m = Math.floor((seconds % 3600) / 60);
  if (h > 0) return `${h}h ${m}m`;
  if (m > 0) return `${m}m`;
  return `${seconds}s`;
}

/** Local wall-clock time, e.g. "09:12". */
export function formatTime(iso: string): string {
  return new Date(iso).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
}

/** Local "YYYY-MM-DD" for a Date. */
export function dateKey(date: Date): string {
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}`;
}

export function todayKey(): string {
  return dateKey(new Date());
}

function parseKey(key: string): Date {
  const [y, m, d] = key.split("-").map(Number);
  return new Date(y, m - 1, d);
}

/** Calendar arithmetic on date keys (DST-safe: uses local noon-free date parts). */
export function addDays(key: string, days: number): string {
  const date = parseKey(key);
  date.setDate(date.getDate() + days);
  return dateKey(date);
}

/** Number of calendar dates from `start` to `end`, inclusive. */
export function inclusiveDays(start: string, end: string): number {
  return Math.round((parseKey(end).getTime() - parseKey(start).getTime()) / 86_400_000) + 1;
}

/** "12.4 KB", "3.1 MB". */
export function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

/** "Mon, 7 Dec 2026". */
export function formatLongDate(key: string): string {
  return parseKey(key).toLocaleDateString([], {
    weekday: "short",
    day: "numeric",
    month: "short",
    year: "numeric",
  });
}

export function appLabel(details: Pick<ActivityDetails, "processName" | "titleState">): string {
  if (details.titleState === "excluded") return "Excluded app";
  return details.processName ?? "Unknown app";
}

export function titleLabel(details: Pick<ActivityDetails, "windowTitle" | "titleState">): string {
  switch (details.titleState) {
    case "full":
      return details.windowTitle ?? "";
    case "redacted":
      return "(title redacted)";
    case "excluded":
      return "(excluded by privacy rule)";
    default:
      return "(no title)";
  }
}

export function usageLabel(app: AppUsage): string {
  switch (app.kind) {
    case "excluded":
      return "Excluded apps";
    case "unknown":
      return "Unknown app";
    default:
      return app.name ?? app.key;
  }
}

export function idleLabel(reason: IdleReason): string {
  return reason === "locked" ? "workstation locked" : "no input";
}

export function percent(share: number): string {
  if (share > 0 && share < 0.01) return "<1%";
  return `${Math.round(share * 100)}%`;
}
