// Badges, stats, banners, and the loading / error / empty states.
import type { HTMLAttributes, ReactNode } from "react";
import { AlertTriangle, CircleAlert, Info, Loader2, RotateCw, X } from "lucide-react";
import { Button } from "./Button";
import { cx } from "./cx";

// ----- Badge --------------------------------------------------------------------------

export type Tone = "neutral" | "accent" | "success" | "warn" | "danger" | "info";

const BADGE: Record<Tone, string> = {
  neutral: "bg-surface-2 text-muted",
  accent: "bg-accent-soft text-accent-text",
  success: "bg-success-soft text-success",
  warn: "bg-warn-soft text-warn",
  danger: "bg-danger-soft text-danger-text",
  info: "bg-info-soft text-info",
};

export function Badge({
  tone = "neutral",
  icon,
  className,
  children,
  ...rest
}: HTMLAttributes<HTMLSpanElement> & { tone?: Tone; icon?: ReactNode }) {
  return (
    <span
      className={cx(
        "inline-flex h-5 items-center gap-1 rounded-full px-2 text-xs font-medium whitespace-nowrap",
        BADGE[tone],
        className,
      )}
      {...rest}
    >
      {icon && <span aria-hidden className="inline-flex">{icon}</span>}
      {children}
    </span>
  );
}

/** A small coloured dot for legends; the colour class is a data colour (bg-active, bg-idle…). */
export function Dot({ className }: { className: string }) {
  return <span className={cx("inline-block size-2 shrink-0 rounded-full", className)} aria-hidden />;
}

// ----- Stat ---------------------------------------------------------------------------

export function Stat({
  label,
  value,
  detail,
  icon,
  size = "lg",
  className,
}: {
  label: ReactNode;
  value: ReactNode;
  detail?: ReactNode;
  icon?: ReactNode;
  size?: "lg" | "sm";
  className?: string;
}) {
  return (
    <div className={cx("min-w-0", className)}>
      <div className="flex items-center gap-1.5 text-xs font-medium tracking-wide text-muted uppercase">
        {icon && <span aria-hidden className="inline-flex">{icon}</span>}
        {label}
      </div>
      <div className={cx("mt-1 font-semibold text-fg tabular-nums", size === "lg" ? "text-2xl" : "text-lg")}>{value}</div>
      {detail && <div className="mt-0.5 text-sm text-muted">{detail}</div>}
    </div>
  );
}

// ----- Banner -------------------------------------------------------------------------

const BANNER: Record<"info" | "warn" | "danger", { box: string; icon: ReactNode }> = {
  info: { box: "border-info/25 bg-info-soft text-info", icon: <Info size={16} /> },
  warn: { box: "border-warn/30 bg-warn-soft text-warn", icon: <AlertTriangle size={16} /> },
  danger: { box: "border-danger/30 bg-danger-soft text-danger-text", icon: <CircleAlert size={16} /> },
};

/** A persistent inline message for a page or card. */
export function Banner({
  tone = "info",
  title,
  children,
  action,
  onDismiss,
  className,
}: {
  tone?: "info" | "warn" | "danger";
  title?: ReactNode;
  children?: ReactNode;
  action?: ReactNode;
  onDismiss?: () => void;
  className?: string;
}) {
  const b = BANNER[tone];
  return (
    <div
      role={tone === "danger" ? "alert" : "status"}
      className={cx("flex items-start gap-3 rounded-lg border px-4 py-3", b.box, className)}
    >
      <span className="mt-0.5 shrink-0" aria-hidden>
        {b.icon}
      </span>
      <div className="min-w-0 flex-1 text-base">
        {title && <p className="font-semibold">{title}</p>}
        {children && <div className={cx(title ? "mt-0.5" : null, "text-fg/80")}>{children}</div>}
        {action && <div className="mt-2">{action}</div>}
      </div>
      {onDismiss && (
        <button
          type="button"
          onClick={onDismiss}
          aria-label="Dismiss"
          className="-mr-1 inline-flex size-7 shrink-0 items-center justify-center rounded-md opacity-70 hover:bg-black/5 hover:opacity-100 dark:hover:bg-white/10"
        >
          <X size={16} aria-hidden />
        </button>
      )}
    </div>
  );
}

// ----- States -------------------------------------------------------------------------

export function Spinner({ size = 16, label }: { size?: number; label?: string }) {
  return (
    <span role={label ? "status" : undefined} className="inline-flex items-center gap-2 text-sm text-muted">
      <Loader2 size={size} className="animate-spin" aria-hidden />
      {label}
    </span>
  );
}

export function Skeleton({ className }: { className?: string }) {
  return <div className={cx("animate-pulse rounded-md bg-surface-2", className)} aria-hidden />;
}

export function EmptyState({
  icon,
  title,
  children,
  action,
  className,
}: {
  icon?: ReactNode;
  title: ReactNode;
  children?: ReactNode;
  action?: ReactNode;
  className?: string;
}) {
  return (
    <div
      className={cx(
        "flex flex-col items-center rounded-card border border-dashed border-strong px-6 py-10 text-center",
        className,
      )}
    >
      {icon && (
        <span className="mb-3 inline-flex size-10 items-center justify-center rounded-full bg-surface-2 text-muted" aria-hidden>
          {icon}
        </span>
      )}
      <p className="text-md font-semibold text-fg">{title}</p>
      {children && <p className="mt-1 max-w-md text-base text-muted">{children}</p>}
      {action && <div className="mt-4">{action}</div>}
    </div>
  );
}

export function ErrorState({
  title = "Something went wrong",
  message,
  onRetry,
  className,
}: {
  title?: ReactNode;
  message: ReactNode;
  onRetry?: () => void;
  className?: string;
}) {
  return (
    <div role="alert" className={cx("rounded-card border border-danger/30 bg-danger-soft px-5 py-4", className)}>
      <div className="flex items-start gap-3">
        <CircleAlert size={18} className="mt-0.5 shrink-0 text-danger-text" aria-hidden />
        <div className="min-w-0 flex-1">
          <p className="font-semibold text-danger-text">{title}</p>
          <p className="mt-0.5 text-base break-words text-fg/80">{message}</p>
        </div>
        {onRetry && (
          <Button size="sm" variant="secondary" icon={<RotateCw size={14} />} onClick={onRetry}>
            Retry
          </Button>
        )}
      </div>
    </div>
  );
}
