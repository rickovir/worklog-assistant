// App shell (UI Stage U3): the sidebar with the tracking control and navigation, and
// the page header. The sidebar collapses to an icon rail below 900 px window width.
import type { ReactNode } from "react";
import {
  CalendarCheck2,
  Clock3,
  Download,
  FolderKanban,
  GitBranch,
  ListChecks,
  Play,
  Settings,
  Square,
  type LucideIcon,
} from "lucide-react";
import type { TrackerStatus } from "../../api";
import { appLabel, formatTime, idleLabel, titleLabel } from "../../lib/format";
import type { Page } from "../../lib/navigation";
import { Badge, Button, Tooltip, cx } from "../../ui";

const NAV: { page: Page; label: string; icon: LucideIcon }[] = [
  { page: "today", label: "Today", icon: Clock3 },
  { page: "review", label: "Review", icon: CalendarCheck2 },
  { page: "activity", label: "Activity", icon: ListChecks },
  { page: "projects", label: "Projects", icon: FolderKanban },
  { page: "sources", label: "Sources", icon: GitBranch },
];

/** Hide text in the collapsed rail, keep it for screen readers. */
const railHidden = "max-[900px]:sr-only";

function NavButton({
  label,
  icon: Icon,
  active,
  shortcut,
  badge,
  onClick,
}: {
  label: string;
  icon: LucideIcon;
  active?: boolean;
  shortcut?: string;
  badge?: ReactNode;
  onClick: () => void;
}) {
  return (
    <Tooltip content={shortcut ? `${label} (${shortcut})` : label} side="right">
      <button
        type="button"
        onClick={onClick}
        aria-current={active ? "page" : undefined}
        className={cx(
          "flex h-9 w-full items-center gap-3 rounded-control px-3 text-base font-medium transition-colors max-[900px]:justify-center max-[900px]:px-0",
          active ? "bg-accent-soft text-accent-text" : "text-muted hover:bg-surface-2 hover:text-fg",
        )}
      >
        <Icon size={18} aria-hidden className="shrink-0" />
        <span className={cx("flex-1 text-left", railHidden)}>{label}</span>
        {badge && <span className={railHidden}>{badge}</span>}
      </button>
    </Tooltip>
  );
}

function TrackingControl({ status, busy, onToggle }: { status: TrackerStatus; busy: boolean; onToggle: () => void }) {
  const { session, current } = status;
  let now: ReactNode = null;
  if (session) {
    if (!current) now = "Waiting for the first observation…";
    else if (current.kind === "activity")
      now = (
        <>
          <span className="font-medium text-fg">{appLabel(current.details)}</span> {titleLabel(current.details)}
        </>
      );
    else now = `Idle (${idleLabel(current.reason)}) since ${formatTime(current.startedAt)}`;
  }
  const label = session ? "Stop tracking" : "Start tracking";
  return (
    <div className="rounded-card border border-subtle bg-canvas p-3 max-[900px]:border-0 max-[900px]:bg-transparent max-[900px]:p-0">
      <div className={cx("flex items-center gap-2 text-sm text-muted", railHidden)} aria-live="polite">
        <span
          className={cx("inline-block size-2 shrink-0 rounded-full", session ? "animate-pulse bg-active" : "bg-faint")}
          aria-hidden
        />
        {session ? `Tracking since ${formatTime(session.startedAt)}` : "Not tracking"}
      </div>
      {now && <p className={cx("mt-1 truncate text-sm text-muted", railHidden)}>{now}</p>}
      <Tooltip content={label} side="right">
        <Button
          variant={session ? "danger" : "success"}
          loading={busy}
          onClick={onToggle}
          icon={session ? <Square size={14} fill="currentColor" /> : <Play size={14} fill="currentColor" />}
          aria-label={label}
          className="mt-3 w-full max-[900px]:mt-0 max-[900px]:size-9 max-[900px]:px-0"
        >
          <span className={railHidden}>{label}</span>
        </Button>
      </Tooltip>
    </div>
  );
}

export function AppShell({
  page,
  onNavigate,
  onExport,
  status,
  trackerBusy,
  onToggleTracking,
  reviewBadge,
  children,
}: {
  page: Page;
  onNavigate: (page: Page) => void;
  onExport: () => void;
  status: TrackerStatus;
  trackerBusy: boolean;
  onToggleTracking: () => void;
  /** Shown next to Review, e.g. how many suggestions are left. */
  reviewBadge?: number;
  children: ReactNode;
}) {
  return (
    <div className="flex h-screen overflow-hidden bg-canvas text-base text-fg">
      <a
        href="#main"
        className="sr-only z-50 rounded-control bg-accent px-3 py-2 font-medium text-accent-fg focus:not-sr-only focus:fixed focus:top-3 focus:left-3"
        onClick={(e) => {
          e.preventDefault();
          document.getElementById("main")?.focus();
        }}
      >
        Skip to content
      </a>
      <aside className="flex w-60 shrink-0 flex-col gap-4 border-r border-subtle bg-surface p-3 max-[900px]:w-16 max-[900px]:items-center max-[900px]:px-2">
        <div className="flex items-center gap-2 px-2 pt-1 max-[900px]:px-0">
          <span className="inline-flex size-7 items-center justify-center rounded-lg bg-accent text-accent-fg" aria-hidden>
            <Clock3 size={16} strokeWidth={2.5} />
          </span>
          <span className={cx("text-md font-semibold", railHidden)}>Worklog</span>
        </div>

        <TrackingControl status={status} busy={trackerBusy} onToggle={onToggleTracking} />

        <nav aria-label="Pages" className="flex w-full flex-col gap-0.5">
          {NAV.map((item, i) => (
            <NavButton
              key={item.page}
              label={item.label}
              icon={item.icon}
              active={page === item.page}
              shortcut={`Ctrl+${i + 1}`}
              onClick={() => onNavigate(item.page)}
              badge={
                item.page === "review" && reviewBadge ? (
                  <Badge tone={page === "review" ? "accent" : "neutral"}>{reviewBadge}</Badge>
                ) : undefined
              }
            />
          ))}
        </nav>

        <div className="mt-auto flex w-full flex-col gap-0.5 border-t border-subtle pt-3">
          <NavButton label="Export JSON…" icon={Download} onClick={onExport} />
          <NavButton
            label="Settings"
            icon={Settings}
            shortcut="Ctrl+6"
            active={page === "settings"}
            onClick={() => onNavigate("settings")}
          />
        </div>
      </aside>

      <main id="main" className="min-w-0 flex-1 overflow-y-auto" tabIndex={-1}>
        <div className="mx-auto max-w-6xl px-8 py-6 max-[900px]:px-5">{children}</div>
      </main>
    </div>
  );
}

export function PageHeader({
  title,
  subtitle,
  actions,
  children,
}: {
  title: ReactNode;
  subtitle?: ReactNode;
  /** Right-aligned page actions; the primary one last. */
  actions?: ReactNode;
  /** A row under the title, e.g. the date switcher. */
  children?: ReactNode;
}) {
  return (
    <header className="mb-6">
      <div className="flex flex-wrap items-end gap-x-4 gap-y-2">
        <div className="min-w-0 flex-1">
          <h1 className="text-xl font-semibold text-fg">
            {title}
            {subtitle && (
              <>
                <span className="sr-only">, </span>
                <span className="ml-3 text-md font-normal text-muted">{subtitle}</span>
              </>
            )}
          </h1>
        </div>
        {actions && <div className="flex items-center gap-2">{actions}</div>}
      </div>
      {children && <div className="mt-4">{children}</div>}
    </header>
  );
}
