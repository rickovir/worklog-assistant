// Radix-based controls: Switch, SegmentedControl (ToggleGroup), Tabs, Disclosure
// (Collapsible) and the row menu (DropdownMenu).
import { useId, type ReactNode } from "react";
import { Collapsible, DropdownMenu, Switch as S, Tabs as T, ToggleGroup } from "radix-ui";
import { ChevronRight, MoreHorizontal } from "lucide-react";
import { cx } from "./cx";
import { Tooltip } from "./Tooltip";

// ----- Switch -------------------------------------------------------------------------

export function Switch({
  checked,
  onCheckedChange,
  label,
  description,
  disabled,
  className,
}: {
  checked: boolean;
  onCheckedChange: (checked: boolean) => void;
  /** Visible label; without one, pass `aria-label` through `label` anyway for screen readers. */
  label: ReactNode;
  description?: ReactNode;
  disabled?: boolean;
  className?: string;
}) {
  const id = useId();
  return (
    <div className={cx("flex items-start gap-3", className)}>
      <S.Root
        id={id}
        checked={checked}
        onCheckedChange={onCheckedChange}
        disabled={disabled}
        aria-describedby={description ? `${id}-d` : undefined}
        className="relative mt-0.5 inline-flex h-5 w-9 shrink-0 cursor-pointer items-center rounded-full bg-strong transition-colors data-[state=checked]:bg-accent disabled:cursor-not-allowed disabled:opacity-50"
      >
        <S.Thumb className="block size-4 translate-x-0.5 rounded-full bg-white shadow-sm transition-transform data-[state=checked]:translate-x-[18px]" />
      </S.Root>
      <div className="min-w-0">
        <label htmlFor={id} className="cursor-pointer text-base text-fg">
          {label}
        </label>
        {description && (
          <p id={`${id}-d`} className="text-sm text-muted">
            {description}
          </p>
        )}
      </div>
    </div>
  );
}

// ----- SegmentedControl ---------------------------------------------------------------

export function SegmentedControl<V extends string>({
  value,
  onChange,
  options,
  label,
  size = "md",
}: {
  value: V;
  onChange: (value: V) => void;
  options: { value: V; label: ReactNode; icon?: ReactNode }[];
  /** Accessible name of the group. */
  label: string;
  size?: "sm" | "md";
}) {
  return (
    <ToggleGroup.Root
      type="single"
      value={value}
      // A segmented control always has a value: ignore the "unselect" Radix allows.
      onValueChange={(v) => v && onChange(v as V)}
      aria-label={label}
      className="inline-flex rounded-control border border-subtle bg-surface-2 p-0.5"
    >
      {options.map((o) => (
        <ToggleGroup.Item
          key={o.value}
          value={o.value}
          className={cx(
            "inline-flex items-center gap-1.5 rounded-[5px] px-3 font-medium text-muted transition-colors hover:text-fg",
            "data-[state=on]:bg-surface data-[state=on]:text-fg data-[state=on]:shadow-xs",
            size === "sm" ? "h-[26px] text-sm" : "h-8 text-base",
          )}
        >
          {o.icon && <span aria-hidden className="inline-flex">{o.icon}</span>}
          {o.label}
        </ToggleGroup.Item>
      ))}
    </ToggleGroup.Root>
  );
}

// ----- Tabs ---------------------------------------------------------------------------

export function Tabs<V extends string>({
  value,
  onChange,
  tabs,
  label,
  children,
}: {
  value: V;
  onChange: (value: V) => void;
  tabs: { value: V; label: ReactNode; badge?: ReactNode }[];
  label: string;
  /** `TabPanel`s, one per tab. */
  children: ReactNode;
}) {
  return (
    <T.Root value={value} onValueChange={(v) => onChange(v as V)}>
      <T.List aria-label={label} className="flex gap-1 border-b border-subtle">
        {tabs.map((t) => (
          <T.Trigger
            key={t.value}
            value={t.value}
            className="-mb-px inline-flex h-10 items-center gap-2 border-b-2 border-transparent px-3 font-medium text-muted transition-colors hover:text-fg data-[state=active]:border-accent data-[state=active]:text-fg"
          >
            {t.label}
            {t.badge}
          </T.Trigger>
        ))}
      </T.List>
      {children}
    </T.Root>
  );
}

export function TabPanel({ value, children, className }: { value: string; children: ReactNode; className?: string }) {
  return (
    <T.Content value={value} className={cx("pt-5 focus-visible:outline-none", className)}>
      {children}
    </T.Content>
  );
}

// ----- Disclosure ---------------------------------------------------------------------

/** "Details on demand": a small toggle that shows more text or controls below it. */
export function Disclosure({
  summary,
  children,
  defaultOpen = false,
  open,
  onOpenChange,
  className,
}: {
  summary: ReactNode;
  children: ReactNode;
  defaultOpen?: boolean;
  open?: boolean;
  onOpenChange?: (open: boolean) => void;
  className?: string;
}) {
  return (
    <Collapsible.Root defaultOpen={defaultOpen} open={open} onOpenChange={onOpenChange} className={className}>
      <Collapsible.Trigger className="group inline-flex items-center gap-1 rounded text-sm font-medium text-accent-text hover:underline">
        <ChevronRight size={14} className="transition-transform group-data-[state=open]:rotate-90" aria-hidden />
        {summary}
      </Collapsible.Trigger>
      <Collapsible.Content className="mt-2 data-[state=open]:animate-wl-fade-in">{children}</Collapsible.Content>
    </Collapsible.Root>
  );
}

// ----- Row menu -----------------------------------------------------------------------

export interface MenuItem {
  label: ReactNode;
  icon?: ReactNode;
  onSelect: () => void;
  disabled?: boolean;
  danger?: boolean;
}

/** A "More" button with a list of secondary actions. `null` entries draw a separator. */
export function Menu({ items, label = "More actions", trigger }: { items: (MenuItem | null)[]; label?: string; trigger?: ReactNode }) {
  return (
    <DropdownMenu.Root>
      <Tooltip content={trigger ? null : label}>
        <DropdownMenu.Trigger asChild>
          {trigger ?? (
            <button
              type="button"
              aria-label={label}
              className="inline-flex size-[30px] items-center justify-center rounded-control text-muted hover:bg-surface-2 hover:text-fg data-[state=open]:bg-surface-2"
            >
              <MoreHorizontal size={16} aria-hidden />
            </button>
          )}
        </DropdownMenu.Trigger>
      </Tooltip>
      <DropdownMenu.Portal>
        <DropdownMenu.Content
          align="end"
          sideOffset={4}
          collisionPadding={8}
          className="z-50 min-w-44 animate-wl-fade-in rounded-lg border border-subtle bg-surface p-1 shadow-pop"
        >
          {items.map((item, i) =>
            item === null ? (
              <DropdownMenu.Separator key={i} className="my-1 h-px bg-subtle" />
            ) : (
              <DropdownMenu.Item
                key={i}
                disabled={item.disabled}
                onSelect={item.onSelect}
                className={cx(
                  "flex h-8 cursor-pointer items-center gap-2 rounded-md px-2 text-base outline-none select-none",
                  "data-[disabled]:cursor-not-allowed data-[disabled]:opacity-40",
                  item.danger
                    ? "text-danger-text data-[highlighted]:bg-danger-soft"
                    : "text-fg data-[highlighted]:bg-surface-2",
                )}
              >
                {item.icon && <span aria-hidden className="inline-flex text-muted">{item.icon}</span>}
                {item.label}
              </DropdownMenu.Item>
            ),
          )}
        </DropdownMenu.Content>
      </DropdownMenu.Portal>
    </DropdownMenu.Root>
  );
}
