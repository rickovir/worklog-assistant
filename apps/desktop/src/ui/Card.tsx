import type { HTMLAttributes, ReactNode } from "react";
import { cx } from "./cx";

export function Card({ className, ...rest }: HTMLAttributes<HTMLElement>) {
  return <section className={cx("min-w-0 rounded-card border border-subtle bg-surface", className)} {...rest} />;
}

/** Title, one optional line of description and an actions slot on the right. */
export function CardHeader({
  title,
  description,
  actions,
  icon,
  className,
}: {
  title: ReactNode;
  description?: ReactNode;
  actions?: ReactNode;
  icon?: ReactNode;
  className?: string;
}) {
  return (
    <header className={cx("flex items-start gap-3 px-5 pt-4 pb-3", className)}>
      {icon && <span className="mt-0.5 text-muted" aria-hidden>{icon}</span>}
      <div className="min-w-0 flex-1">
        <h3 className="text-md font-semibold text-fg">{title}</h3>
        {description && <p className="mt-0.5 text-sm text-muted">{description}</p>}
      </div>
      {actions && <div className="flex shrink-0 items-center gap-2">{actions}</div>}
    </header>
  );
}

export function CardBody({ className, ...rest }: HTMLAttributes<HTMLDivElement>) {
  return <div className={cx("px-5 pb-5", className)} {...rest} />;
}

/** Small uppercase label above a group of content. */
export function SectionLabel({ className, ...rest }: HTMLAttributes<HTMLHeadingElement>) {
  return <h4 className={cx("text-xs font-semibold tracking-wide text-muted uppercase", className)} {...rest} />;
}

export function Divider({ className }: { className?: string }) {
  return <hr className={cx("border-subtle", className)} />;
}

export function Kbd({ children }: { children: ReactNode }) {
  return (
    <kbd className="rounded border border-strong bg-surface-2 px-1.5 py-px font-mono text-xs text-muted">{children}</kbd>
  );
}
