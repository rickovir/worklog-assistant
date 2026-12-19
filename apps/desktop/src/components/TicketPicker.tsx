// Chooses one ticket from up to a few hundred. Not a native select: on Windows its arrow
// keys change the value at once, and every change here moves entries. Nothing changes until
// Enter or a click. The search matches key, title and parent.
import { useId, useRef, useState } from "react";
import { Popover } from "radix-ui";
import { Check, ChevronDown } from "lucide-react";
import type { DraftTicket } from "../api";
import { controlClass, cx } from "../ui";

function matches(ticket: DraftTicket, words: string[]): boolean {
  const text = `${ticket.key} ${ticket.summary} ${ticket.parent?.key ?? ""} ${ticket.parent?.summary ?? ""}`.toLowerCase();
  return words.every((word) => text.includes(word));
}

export function TicketPicker({
  tickets,
  value,
  onChoose,
  label,
  disabled,
  className,
}: {
  tickets: DraftTicket[];
  /** The chosen key, or null. */
  value: string | null;
  onChoose: (key: string) => void;
  /** Accessible name, without the chosen ticket. */
  label: string;
  disabled?: boolean;
  className?: string;
}) {
  const id = useId();
  const [open, setOpen] = useState(false);
  const [search, setSearch] = useState("");
  const [active, setActive] = useState(0);
  const list = useRef<HTMLUListElement>(null);

  const words = search.toLowerCase().split(/\s+/).filter(Boolean);
  const found = tickets.filter((t) => matches(t, words));
  const chosen = tickets.find((t) => t.key === value);

  function changeOpen(next: boolean) {
    setOpen(next);
    if (next) {
      setSearch("");
      setActive(Math.max(0, tickets.findIndex((t) => t.key === value)));
    }
  }

  function moveTo(index: number) {
    const next = Math.min(found.length - 1, Math.max(0, index));
    setActive(next);
    list.current?.children[next]?.scrollIntoView({ block: "nearest" });
  }

  function choose(key: string) {
    setOpen(false);
    if (key !== value) onChoose(key);
  }

  return (
    // Modal, so that its list scrolls with the mouse wheel inside a dialog.
    <Popover.Root modal open={open} onOpenChange={changeOpen}>
      <Popover.Trigger
        disabled={disabled}
        data-ticket-picker
        aria-label={`${label}: ${chosen ? `${chosen.key} ${chosen.summary}` : "no ticket chosen"}`}
        className={cx(controlClass, "flex h-[30px] items-center gap-2 text-left text-sm", className)}
      >
        {chosen ? (
          <span className="min-w-0 flex-1 truncate">
            <span className="font-semibold">{chosen.key}</span> <span className="text-muted">{chosen.summary}</span>
          </span>
        ) : (
          <span className="flex-1 text-muted">Choose a ticket…</span>
        )}
        <ChevronDown size={14} className="shrink-0 text-faint" aria-hidden />
      </Popover.Trigger>
      <Popover.Portal>
        <Popover.Content
          align="start"
          sideOffset={4}
          collisionPadding={8}
          aria-label={label}
          onOpenAutoFocus={() => requestAnimationFrame(() => moveTo(active))}
          className="z-50 flex max-h-[min(22rem,var(--radix-popover-content-available-height))] w-[max(22rem,var(--radix-popover-trigger-width))] max-w-[calc(100vw-1rem)] animate-wl-fade-in flex-col rounded-lg border border-subtle bg-surface shadow-pop focus:outline-none"
        >
          <div className="p-2">
            <input
              role="combobox"
              aria-expanded
              aria-controls={`${id}-list`}
              aria-activedescendant={found[active] ? `${id}-${active}` : undefined}
              aria-label="Search tickets"
              placeholder="Search by key or title"
              className={cx(controlClass, "h-[30px] text-sm")}
              value={search}
              onChange={(e) => {
                setSearch(e.target.value);
                setActive(0);
              }}
              onKeyDown={(e) => {
                if (e.key === "ArrowDown") moveTo(active + 1);
                else if (e.key === "ArrowUp") moveTo(active - 1);
                else if (e.key === "Enter" && found[active]) choose(found[active].key);
                else return;
                e.preventDefault();
              }}
            />
          </div>
          <ul ref={list} id={`${id}-list`} role="listbox" aria-label="Tickets" className="min-h-0 overflow-y-auto px-1 pb-1">
            {found.map((t, i) => (
              <li
                key={t.key}
                id={`${id}-${i}`}
                role="option"
                aria-selected={t.key === value}
                onMouseMove={() => setActive(i)}
                onClick={() => choose(t.key)}
                className={cx("flex cursor-pointer gap-2 rounded-md px-2 py-1.5 text-sm", i === active && "bg-surface-2")}
              >
                <Check size={14} className={cx("mt-0.5 shrink-0 text-accent-text", t.key !== value && "invisible")} aria-hidden />
                <span className="min-w-0">
                  <span className="font-semibold text-fg">{t.key}</span> <span className="text-fg">{t.summary}</span>
                  <span className="block truncate text-xs text-muted">
                    {[t.issueType, t.status, t.parent && `${t.parent.key} ${t.parent.summary}`].filter(Boolean).join(" · ")}
                  </span>
                </span>
              </li>
            ))}
          </ul>
          {found.length === 0 && <p className="px-3 pb-3 text-sm text-muted">No ticket of your list matches.</p>}
        </Popover.Content>
      </Popover.Portal>
    </Popover.Root>
  );
}
