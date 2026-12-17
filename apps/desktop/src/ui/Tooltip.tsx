import type { ReactNode } from "react";
import { Tooltip as T } from "radix-ui";

/** Wrap the app once; tooltips open after a short delay and skip it while moving between them. */
export function TooltipProvider({ children }: { children: ReactNode }) {
  return (
    <T.Provider delayDuration={400} skipDelayDuration={200}>
      {children}
    </T.Provider>
  );
}

/** A short text label for its single focusable child. Needs `TooltipProvider` above it. */
export function Tooltip({
  content,
  side = "top",
  children,
}: {
  content: ReactNode;
  side?: "top" | "right" | "bottom" | "left";
  children: ReactNode;
}) {
  if (content === null || content === undefined || content === "") return <>{children}</>;
  return (
    <T.Root>
      <T.Trigger asChild>{children}</T.Trigger>
      <T.Portal>
        <T.Content
          side={side}
          sideOffset={6}
          collisionPadding={8}
          className="z-50 max-w-xs animate-wl-fade-in rounded-md bg-slate-900 px-2 py-1 text-xs text-white shadow-pop dark:bg-slate-100 dark:text-slate-900"
        >
          {content}
        </T.Content>
      </T.Portal>
    </T.Root>
  );
}
