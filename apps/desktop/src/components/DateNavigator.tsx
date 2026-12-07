import { addDays, formatLongDate } from "../lib/format";

const navButton =
  "rounded-md border border-slate-300 bg-white px-3 py-1 hover:bg-slate-100 disabled:cursor-not-allowed disabled:opacity-40";

export function DateNavigator({
  date,
  today,
  loading,
  onChange,
  onExport,
}: {
  date: string;
  today: string;
  loading: boolean;
  onChange: (date: string) => void;
  onExport: () => void;
}) {
  const isToday = date === today;
  return (
    <nav className="mt-6 flex flex-wrap items-center gap-2" aria-label="Choose day">
      <button type="button" className={navButton} onClick={() => onChange(addDays(date, -1))} aria-label="Previous day">
        ◀
      </button>
      <h2 className="min-w-44 text-center text-base font-semibold">
        {isToday ? "Today" : formatLongDate(date)}
        {isToday && <span className="ml-2 font-normal text-slate-500">{formatLongDate(date)}</span>}
      </h2>
      <button
        type="button"
        className={navButton}
        onClick={() => onChange(addDays(date, 1))}
        disabled={date >= today}
        aria-label="Next day"
      >
        ▶
      </button>
      <button type="button" className={navButton} onClick={() => onChange(today)} disabled={isToday}>
        Today
      </button>
      <input
        type="date"
        className="rounded-md border border-slate-300 bg-white px-2 py-1"
        value={date}
        max={today}
        onChange={(e) => {
          // Ignore cleared or future input; navigation never goes past today.
          if (e.target.value && e.target.value <= today) onChange(e.target.value);
        }}
        aria-label="Pick a date"
      />
      {loading && <span className="text-xs text-slate-400">Updating…</span>}
      <button type="button" className={`${navButton} ml-auto`} onClick={onExport}>
        Export JSON…
      </button>
    </nav>
  );
}
