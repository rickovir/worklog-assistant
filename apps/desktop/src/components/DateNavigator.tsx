// The app-wide date switcher in the page header of Today, Review and Activity.
// Navigation never goes past today. Keyboard: Alt+←/→ and T (see App.tsx).
import { CalendarDays, ChevronLeft, ChevronRight } from "lucide-react";
import { addDays, formatLongDate } from "../lib/format";
import { Button, IconButton, Spinner, controlClass, cx } from "../ui";

export function DateNavigator({
  date,
  today,
  loading,
  onChange,
}: {
  date: string;
  today: string;
  loading: boolean;
  onChange: (date: string) => void;
}) {
  const isToday = date === today;
  return (
    <nav className="flex flex-wrap items-center gap-2" aria-label="Choose day">
      <div className="flex items-center gap-1">
        <IconButton
          variant="secondary"
          label="Previous day (Alt+←)"
          icon={<ChevronLeft size={16} />}
          onClick={() => onChange(addDays(date, -1))}
        />
        <IconButton
          variant="secondary"
          label="Next day (Alt+→)"
          icon={<ChevronRight size={16} />}
          onClick={() => onChange(addDays(date, 1))}
          disabled={date >= today}
        />
      </div>
      <Button onClick={() => onChange(today)} disabled={isToday} title="Today (T)">
        Today
      </Button>
      <label className="relative">
        <span className="sr-only">Pick a date</span>
        <CalendarDays
          size={16}
          className="pointer-events-none absolute top-1/2 left-2.5 -translate-y-1/2 text-muted"
          aria-hidden
        />
        <input
          type="date"
          className={cx(controlClass, "h-9 w-auto pl-8 tabular-nums")}
          value={date}
          max={today}
          onChange={(e) => {
            // Ignore cleared or future input; navigation never goes past today.
            if (e.target.value && e.target.value <= today) onChange(e.target.value);
          }}
        />
      </label>
      {loading && <Spinner label="Updating…" />}
    </nav>
  );
}

/** The page title for a dated page: "Today" with the long date, or the long date alone. */
export function dateTitle(date: string, today: string): { title: string; subtitle?: string } {
  return date === today ? { title: "Today", subtitle: formatLongDate(date) } : { title: formatLongDate(date) };
}
