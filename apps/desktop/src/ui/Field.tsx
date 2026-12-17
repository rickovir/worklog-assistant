import {
  cloneElement,
  forwardRef,
  isValidElement,
  useId,
  type InputHTMLAttributes,
  type ReactElement,
  type ReactNode,
  type SelectHTMLAttributes,
  type TextareaHTMLAttributes,
} from "react";
import { Check } from "lucide-react";
import { controlClass, cx } from "./cx";

/**
 * A label, one control, a one-line hint and an error. The control gets the id,
 * `aria-describedby` and `aria-invalid` wired up.
 */
export function Field({
  label,
  hint,
  error,
  children,
  className,
  trailing,
}: {
  label: ReactNode;
  hint?: ReactNode;
  error?: ReactNode;
  children: ReactElement<{ id?: string; "aria-describedby"?: string; "aria-invalid"?: boolean }>;
  className?: string;
  /** Shown right of the label, e.g. a character count. */
  trailing?: ReactNode;
}) {
  const id = useId();
  const hintId = hint ? `${id}-hint` : undefined;
  const errorId = error ? `${id}-error` : undefined;
  const describedBy = [hintId, errorId].filter(Boolean).join(" ") || undefined;
  const control = isValidElement(children)
    ? cloneElement(children, { id, "aria-describedby": describedBy, "aria-invalid": error ? true : undefined })
    : children;
  return (
    <div className={cx("flex min-w-0 flex-col gap-1", className)}>
      <div className="flex items-baseline justify-between gap-2">
        <label htmlFor={id} className="text-sm font-medium text-fg">
          {label}
        </label>
        {trailing && <span className="text-xs text-faint">{trailing}</span>}
      </div>
      {control}
      {hint && !error && (
        <p id={hintId} className="text-xs text-muted">
          {hint}
        </p>
      )}
      {error && (
        <p id={errorId} className="text-xs text-danger-text" role="alert">
          {error}
        </p>
      )}
    </div>
  );
}

export const Input = forwardRef<HTMLInputElement, InputHTMLAttributes<HTMLInputElement> & { mono?: boolean }>(
  function Input({ className, mono, ...rest }, ref) {
    return <input ref={ref} className={cx(controlClass, "h-9", mono && "font-mono text-sm", className)} {...rest} />;
  },
);

export const Textarea = forwardRef<HTMLTextAreaElement, TextareaHTMLAttributes<HTMLTextAreaElement>>(
  function Textarea({ className, ...rest }, ref) {
    return <textarea ref={ref} className={cx(controlClass, "min-h-16 py-1.5", className)} {...rest} />;
  },
);

/**
 * The native select, styled: kept for long lists because it has keyboard type-ahead
 * and the system's own list on Windows.
 */
export const NativeSelect = forwardRef<HTMLSelectElement, Omit<SelectHTMLAttributes<HTMLSelectElement>, "size"> & { size?: "sm" | "md" }>(
  function NativeSelect({ className, size = "md", ...rest }, ref) {
    return (
      <select
        ref={ref}
        className={cx(
          controlClass,
          "appearance-none bg-[length:16px] bg-[right_0.5rem_center] bg-no-repeat pr-8",
          "bg-[url(\"data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24' fill='none' stroke='%2394a3b8' stroke-width='2' stroke-linecap='round' stroke-linejoin='round'%3E%3Cpath d='m6 9 6 6 6-6'/%3E%3C/svg%3E\")]",
          size === "sm" ? "h-[30px] text-sm" : "h-9",
          className,
        )}
        {...rest}
      />
    );
  },
);

/** A checkbox with its label on the right; the whole row is clickable. */
export function Checkbox({
  label,
  description,
  className,
  ...rest
}: Omit<InputHTMLAttributes<HTMLInputElement>, "type"> & { label?: ReactNode; description?: ReactNode }) {
  const box = (
    <span className="relative inline-flex size-4 shrink-0">
      <input
        type="checkbox"
        className="peer size-4 cursor-pointer appearance-none rounded-[4px] border border-strong bg-surface transition-colors checked:border-accent checked:bg-accent disabled:cursor-not-allowed disabled:opacity-50"
        {...rest}
      />
      <Check
        size={12}
        strokeWidth={3}
        className="pointer-events-none absolute top-0.5 left-0.5 hidden text-accent-fg peer-checked:block"
        aria-hidden
      />
    </span>
  );
  if (!label) return <span className={className}>{box}</span>;
  return (
    <label className={cx("inline-flex cursor-pointer items-start gap-2 text-base text-fg", className)}>
      <span className="mt-[3px]">{box}</span>
      <span>
        {label}
        {description && <span className="block text-sm text-muted">{description}</span>}
      </span>
    </label>
  );
}
