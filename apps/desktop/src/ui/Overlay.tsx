// Dialog, ConfirmDialog and Drawer (a side sheet), all on Radix Dialog: focus is
// trapped while open, Escape closes, focus returns to the trigger.
import { useRef, useState, type ReactNode } from "react";
import { Dialog as D } from "radix-ui";
import { X } from "lucide-react";
import { Button } from "./Button";
import { cx } from "./cx";

const overlay = "fixed inset-0 z-40 bg-slate-950/40 animate-wl-fade-in dark:bg-black/60";

/**
 * Our dialogs open from state, not from a Radix trigger, so Radix cannot know where focus
 * came from. Remember the focused element when opening and return to it on close.
 */
function useReturnFocus() {
  const from = useRef<HTMLElement | null>(null);
  return {
    onOpenAutoFocus: () => {
      from.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    },
    onCloseAutoFocus: (e: Event) => {
      const target = from.current;
      from.current = null;
      if (target?.isConnected) {
        e.preventDefault();
        target.focus();
      }
    },
  };
}

function CloseButton() {
  return (
    <D.Close
      aria-label="Close"
      className="inline-flex size-8 shrink-0 items-center justify-center rounded-md text-muted hover:bg-surface-2 hover:text-fg"
    >
      <X size={18} aria-hidden />
    </D.Close>
  );
}

const DIALOG_WIDTH = { sm: "max-w-sm", md: "max-w-lg", lg: "max-w-2xl", xl: "max-w-4xl" };

export function Dialog({
  open,
  onOpenChange,
  title,
  description,
  children,
  footer,
  width = "md",
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  title: ReactNode;
  /** One line under the title; also the dialog's accessible description. */
  description?: ReactNode;
  children?: ReactNode;
  /** Buttons, right-aligned; the primary action last. */
  footer?: ReactNode;
  width?: "sm" | "md" | "lg" | "xl";
}) {
  const returnFocus = useReturnFocus();
  return (
    <D.Root open={open} onOpenChange={onOpenChange}>
      <D.Portal>
        <D.Overlay className={overlay} />
        <D.Content
          {...returnFocus}
          className={cx(
            "fixed top-1/2 left-1/2 z-50 flex max-h-[85vh] w-[calc(100vw-2rem)] -translate-x-1/2 -translate-y-1/2 flex-col",
            "animate-wl-pop-in rounded-dialog border border-subtle bg-surface shadow-pop focus:outline-none",
            DIALOG_WIDTH[width],
          )}
          {...(description ? {} : { "aria-describedby": undefined })}
        >
          <header className="flex items-start gap-3 px-6 pt-5">
            <div className="min-w-0 flex-1">
              <D.Title className="text-lg font-semibold text-fg">{title}</D.Title>
              {description && <D.Description className="mt-1 text-base text-muted">{description}</D.Description>}
            </div>
            <CloseButton />
          </header>
          {children && <div className="min-h-0 overflow-y-auto px-6 py-4">{children}</div>}
          {footer && (
            <footer className={cx("flex justify-end gap-2 border-t border-subtle px-6 py-4", !children && "mt-4")}>
              {footer}
            </footer>
          )}
        </D.Content>
      </D.Portal>
    </D.Root>
  );
}

/** Asks before an action that cannot be undone. Stays open (busy) until the action settles. */
export function ConfirmDialog({
  open,
  onOpenChange,
  title,
  children,
  confirmLabel,
  danger = false,
  disabled = false,
  onConfirm,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  title: ReactNode;
  children?: ReactNode;
  confirmLabel: string;
  danger?: boolean;
  /** While what you need to know first is still loading. */
  disabled?: boolean;
  onConfirm: () => Promise<unknown> | void;
}) {
  const [busy, setBusy] = useState(false);
  return (
    <Dialog
      open={open}
      onOpenChange={(o) => !busy && onOpenChange(o)}
      title={title}
      width="sm"
      footer={
        <>
          <Button variant="secondary" disabled={busy} onClick={() => onOpenChange(false)}>
            Cancel
          </Button>
          <Button
            variant={danger ? "danger" : "primary"}
            loading={busy}
            disabled={busy || disabled}
            onClick={async () => {
              setBusy(true);
              try {
                await onConfirm();
                onOpenChange(false);
              } finally {
                setBusy(false);
              }
            }}
          >
            {confirmLabel}
          </Button>
        </>
      }
    >
      {children && <div className="text-base text-muted">{children}</div>}
    </Dialog>
  );
}

export function Drawer({
  open,
  onOpenChange,
  title,
  description,
  children,
  footer,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  title: ReactNode;
  description?: ReactNode;
  children: ReactNode;
  footer?: ReactNode;
}) {
  const returnFocus = useReturnFocus();
  return (
    <D.Root open={open} onOpenChange={onOpenChange}>
      <D.Portal>
        <D.Overlay className={overlay} />
        <D.Content
          {...returnFocus}
          className="fixed inset-y-0 right-0 z-50 flex w-[min(28rem,100vw)] animate-wl-drawer-in flex-col border-l border-subtle bg-surface shadow-pop focus:outline-none"
          {...(description ? {} : { "aria-describedby": undefined })}
        >
          <header className="flex items-start gap-3 border-b border-subtle px-5 py-4">
            <div className="min-w-0 flex-1">
              <D.Title className="text-lg font-semibold text-fg">{title}</D.Title>
              {description && <D.Description className="mt-0.5 text-sm text-muted">{description}</D.Description>}
            </div>
            <CloseButton />
          </header>
          <div className="min-h-0 flex-1 overflow-y-auto px-5 py-4">{children}</div>
          {footer && <footer className="flex justify-end gap-2 border-t border-subtle px-5 py-3">{footer}</footer>}
        </D.Content>
      </D.Portal>
    </D.Root>
  );
}
