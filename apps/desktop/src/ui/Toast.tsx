// Toasts (Radix Toast): short confirmations after an action ("Entry approved") and
// errors from actions. Success toasts close after 4 s; errors stay until dismissed.
import { createContext, useCallback, useContext, useMemo, useState, type ReactNode } from "react";
import { Toast as T } from "radix-ui";
import { CheckCircle2, CircleAlert, Info, X } from "lucide-react";
import { cx } from "./cx";

export type ToastTone = "success" | "error" | "info";

interface ToastItem {
  id: number;
  tone: ToastTone;
  title: ReactNode;
  description?: ReactNode;
}

interface ToastApi {
  show: (toast: Omit<ToastItem, "id">) => void;
  success: (title: ReactNode, description?: ReactNode) => void;
  error: (title: ReactNode, description?: ReactNode) => void;
}

const ToastContext = createContext<ToastApi | null>(null);

const TONE: Record<ToastTone, { icon: ReactNode; className: string }> = {
  success: { icon: <CheckCircle2 size={18} />, className: "text-success" },
  error: { icon: <CircleAlert size={18} />, className: "text-danger-text" },
  info: { icon: <Info size={18} />, className: "text-info" },
};

export function ToastProvider({ children }: { children: ReactNode }) {
  const [toasts, setToasts] = useState<ToastItem[]>([]);
  const remove = useCallback((id: number) => setToasts((all) => all.filter((t) => t.id !== id)), []);
  const show = useCallback((toast: Omit<ToastItem, "id">) => {
    setToasts((all) => [...all.slice(-3), { ...toast, id: Date.now() + Math.random() }]);
  }, []);
  const api = useMemo<ToastApi>(
    () => ({
      show,
      success: (title, description) => show({ tone: "success", title, description }),
      error: (title, description) => show({ tone: "error", title, description }),
    }),
    [show],
  );

  return (
    <ToastContext.Provider value={api}>
      <T.Provider swipeDirection="right" label="Notifications">
        {children}
        {toasts.map((t) => (
          <T.Root
            key={t.id}
            type={t.tone === "error" ? "foreground" : "background"}
            // Errors stay until dismissed; Infinity disables the timer.
            duration={t.tone === "error" ? Infinity : 4000}
            onOpenChange={(open) => !open && remove(t.id)}
            className={cx(
              "flex items-start gap-3 rounded-lg border border-subtle bg-surface px-4 py-3 shadow-pop",
              "data-[state=open]:animate-wl-toast-in data-[state=closed]:animate-wl-fade-out",
              "data-[swipe=move]:translate-x-[var(--radix-toast-swipe-move-x)] data-[swipe=end]:animate-wl-fade-out",
            )}
          >
            <span className={cx("mt-px shrink-0", TONE[t.tone].className)} aria-hidden>
              {TONE[t.tone].icon}
            </span>
            <div className="min-w-0 flex-1">
              <T.Title className="font-semibold text-fg">{t.title}</T.Title>
              {t.description && (
                <T.Description className="mt-0.5 text-sm break-words text-muted">{t.description}</T.Description>
              )}
            </div>
            <T.Close
              aria-label="Dismiss"
              className="-mr-1 inline-flex size-6 shrink-0 items-center justify-center rounded text-muted hover:bg-surface-2 hover:text-fg"
            >
              <X size={14} aria-hidden />
            </T.Close>
          </T.Root>
        ))}
        <T.Viewport className="fixed right-0 bottom-0 z-[60] m-0 flex w-[min(24rem,100vw)] list-none flex-col gap-2 p-5 outline-none" />
      </T.Provider>
    </ToastContext.Provider>
  );
}

export function useToast(): ToastApi {
  const api = useContext(ToastContext);
  if (!api) throw new Error("useToast needs a ToastProvider above it");
  return api;
}
