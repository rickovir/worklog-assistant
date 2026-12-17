import type { ReactNode } from "react";
import { Badge } from "../ui";

/** A titled column of the Review page ("To review", "Your entries"). */
export function ReviewSection({
  title,
  count,
  actions,
  children,
  ...rest
}: {
  title: ReactNode;
  count?: ReactNode;
  actions?: ReactNode;
  children: ReactNode;
} & Record<`data-${string}`, unknown>) {
  return (
    <section className="min-w-0" {...rest}>
      <div className="mb-3 flex flex-wrap items-center gap-2">
        <h2 className="text-md font-semibold text-fg">{title}</h2>
        {count !== undefined && <Badge>{count}</Badge>}
        {actions && <div className="ml-auto flex flex-wrap items-center gap-2">{actions}</div>}
      </div>
      {children}
    </section>
  );
}
