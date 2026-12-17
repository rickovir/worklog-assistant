import { forwardRef, type ButtonHTMLAttributes, type ReactNode } from "react";
import { Loader2 } from "lucide-react";
import { cx } from "./cx";
import { Tooltip } from "./Tooltip";

export type ButtonVariant = "primary" | "secondary" | "ghost" | "danger" | "success";
export type ButtonSize = "sm" | "md";

const VARIANT: Record<ButtonVariant, string> = {
  primary: "bg-accent text-accent-fg hover:bg-accent-hover shadow-xs",
  secondary: "border border-strong bg-surface text-fg hover:bg-surface-2",
  ghost: "text-muted hover:bg-surface-2 hover:text-fg",
  danger: "bg-danger text-white hover:bg-danger-hover shadow-xs",
  success: "bg-emerald-600 text-white hover:bg-emerald-700 shadow-xs",
};

const SIZE: Record<ButtonSize, string> = {
  sm: "h-[30px] gap-1.5 px-2.5 text-sm",
  md: "h-9 gap-2 px-3.5 text-base",
};

export interface ButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  variant?: ButtonVariant;
  size?: ButtonSize;
  /** Shows a spinner, sets aria-busy and blocks clicks; the width stays the same. */
  loading?: boolean;
  icon?: ReactNode;
}

export const Button = forwardRef<HTMLButtonElement, ButtonProps>(function Button(
  { variant = "secondary", size = "md", loading = false, icon, className, children, disabled, type = "button", ...rest },
  ref,
) {
  return (
    <button
      ref={ref}
      type={type}
      disabled={disabled || loading}
      aria-busy={loading || undefined}
      className={cx(
        "relative inline-flex shrink-0 items-center justify-center rounded-control font-medium whitespace-nowrap",
        "transition-colors disabled:cursor-not-allowed disabled:opacity-50",
        VARIANT[variant],
        SIZE[size],
        className,
      )}
      {...rest}
    >
      {loading && <Loader2 size={16} className="absolute animate-spin" aria-hidden />}
      <span className={cx("inline-flex items-center gap-[inherit]", loading && "invisible")}>
        {icon && <span className="-ml-0.5 inline-flex" aria-hidden>{icon}</span>}
        {children}
      </span>
    </button>
  );
});

export interface IconButtonProps extends Omit<ButtonHTMLAttributes<HTMLButtonElement>, "children"> {
  /** Required: becomes the accessible name and the tooltip. */
  label: string;
  icon: ReactNode;
  variant?: "ghost" | "secondary";
  size?: ButtonSize;
}

export const IconButton = forwardRef<HTMLButtonElement, IconButtonProps>(function IconButton(
  { label, icon, variant = "ghost", size = "md", className, type = "button", ...rest },
  ref,
) {
  return (
    <Tooltip content={label}>
      <button
        ref={ref}
        type={type}
        aria-label={label}
        className={cx(
          "inline-flex shrink-0 items-center justify-center rounded-control transition-colors",
          "disabled:cursor-not-allowed disabled:opacity-40",
          variant === "ghost" ? "text-muted hover:bg-surface-2 hover:text-fg" : "border border-strong bg-surface text-fg hover:bg-surface-2",
          size === "sm" ? "size-[30px]" : "size-9",
          className,
        )}
        {...rest}
      >
        <span aria-hidden className="inline-flex">{icon}</span>
      </button>
    </Tooltip>
  );
});
