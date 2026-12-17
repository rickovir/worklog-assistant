// JSON export (ADR-0007): one day or a range of up to 31 days. The file location is
// chosen in the native Save dialog opened by the backend; this panel never handles paths
// other than displaying the result. With "Include approved entries" (ADR-0019, on by
// default) the file is schema 1.1 with your approved Day review entries; off, it is 1.0.
import { useState } from "react";
import { api, errorMessage, type ExportResult, type PrivacyPolicy } from "../api";
import { formatBytes, formatLongDate, inclusiveDays } from "../lib/format";

const MAX_DAYS = 31;

type Outcome = { kind: "saved"; result: ExportResult } | { kind: "error"; message: string } | null;

function privacyNote(policy: PrivacyPolicy | null): string {
  if (!policy) return "Privacy settings apply to the export.";
  const enabled = policy.rules.filter((r) => r.enabled);
  const excludes = enabled.filter((r) => r.action === "exclude").length;
  const redacts = enabled.length - excludes;
  const titles =
    policy.titleMode === "full" ? "included where your privacy rules allow" : "not included (titles are off)";
  const rules = [
    excludes > 0 && `${excludes} exclude rule${excludes > 1 ? "s" : ""}`,
    redacts > 0 && `${redacts} redact rule${redacts > 1 ? "s" : ""}`,
  ].filter(Boolean);
  return `Window titles: ${titles}${rules.length ? ` (${rules.join(", ")})` : ""}. Excluded apps are exported without their names.`;
}

/** What is left to review in the exported days, or null when nothing is. */
function reviewNote(result: ExportResult): string | null {
  const parts = [
    result.draftCount > 0 && `${result.draftCount} draft${result.draftCount === 1 ? " was" : "s were"} not exported`,
    result.changedCount > 0 &&
      `${result.changedCount} approved entr${result.changedCount === 1 ? "y has" : "ies have"} changed since you decided (exported, flagged)`,
  ].filter(Boolean);
  if (parts.length === 0) return null;
  return `${parts.join("; ")}. Finish the day review and export again to include them as decided.`;
}

export function ExportPanel({
  date,
  today,
  running,
  privacy,
  onClose,
}: {
  date: string;
  today: string;
  running: boolean;
  privacy: PrivacyPolicy | null;
  onClose: () => void;
}) {
  const [mode, setMode] = useState<"day" | "range">("day");
  const [start, setStart] = useState(date);
  const [end, setEnd] = useState(date);
  // Decision E (ADR-0019): on by default; off writes the unchanged 1.0 file.
  const [includeEntries, setIncludeEntries] = useState(true);
  const [busy, setBusy] = useState(false);
  const [outcome, setOutcome] = useState<Outcome>(null);

  const [from, to] = mode === "day" ? [date, date] : [start, end];
  const days = inclusiveDays(from, to);
  let invalid: string | null = null;
  if (!from || !to) invalid = "Choose both dates.";
  else if (to < from) invalid = "The end date is before the start date.";
  else if (to > today) invalid = "The range cannot end after today.";
  else if (days > MAX_DAYS) invalid = `At most ${MAX_DAYS} days can be exported at once (selected: ${days}).`;

  async function runExport() {
    setBusy(true);
    setOutcome(null);
    try {
      const result = await api.exportJson(from, to, includeEntries);
      // `null`: the Save dialog was cancelled; nothing to report.
      if (result) setOutcome({ kind: "saved", result });
    } catch (e) {
      setOutcome({ kind: "error", message: errorMessage(e) });
    } finally {
      setBusy(false);
    }
  }

  const radio = "flex items-center gap-2";
  const input = "rounded-md border border-slate-300 bg-white px-2 py-1 disabled:opacity-50";

  return (
    <section className="mt-4 rounded-md border border-slate-200 bg-white p-4" aria-label="Export JSON">
      <div className="flex items-center justify-between">
        <h3 className="font-semibold">Export JSON</h3>
        <button type="button" className="text-slate-500 hover:underline" onClick={onClose}>
          Close
        </button>
      </div>

      <fieldset className="mt-3 space-y-2" disabled={busy}>
        <legend className="sr-only">What to export</legend>
        <label className={radio}>
          <input type="radio" name="export-mode" checked={mode === "day"} onChange={() => setMode("day")} />
          This day ({formatLongDate(date)})
        </label>
        <label className={radio}>
          <input type="radio" name="export-mode" checked={mode === "range"} onChange={() => setMode("range")} />
          Date range
        </label>
        {mode === "range" && (
          <div className="ml-6 flex flex-wrap items-center gap-2">
            <input
              type="date"
              className={input}
              value={start}
              max={today}
              onChange={(e) => setStart(e.target.value)}
              aria-label="First day"
            />
            <span>to</span>
            <input
              type="date"
              className={input}
              value={end}
              max={today}
              onChange={(e) => setEnd(e.target.value)}
              aria-label="Last day"
            />
            {!invalid && <span className="text-slate-500">{days} days</span>}
          </div>
        )}
      </fieldset>

      <label className={`${radio} mt-3`}>
        <input
          type="checkbox"
          checked={includeEntries}
          disabled={busy}
          onChange={(e) => setIncludeEntries(e.target.checked)}
        />
        Include approved entries (schema 1.1)
      </label>
      {includeEntries ? (
        <p className="ml-6 mt-1 text-xs text-slate-600">
          Approved entries are included with their notes. Drafts are counted but not exported.
        </p>
      ) : (
        <p className="ml-6 mt-1 text-xs text-slate-600">Only recorded activity is exported (schema 1.0).</p>
      )}

      <p className="mt-3 text-xs text-slate-600">{privacyNote(privacy)}</p>
      {running && to >= today && (
        <p className="mt-1 text-xs text-slate-600">
          The running session is included up to its last saved checkpoint (at most 30 s ago).
        </p>
      )}
      {invalid && <p className="mt-2 text-xs text-rose-700">{invalid}</p>}

      <button
        type="button"
        className="mt-3 rounded-md bg-slate-800 px-3 py-1.5 font-medium text-white hover:bg-slate-900 disabled:opacity-50"
        disabled={busy || invalid !== null}
        onClick={runExport}
      >
        {busy ? "Exporting…" : "Export…"}
      </button>

      {outcome?.kind === "saved" && (
        <p role="status" className="mt-3 break-all rounded-md bg-emerald-50 p-2 text-emerald-900">
          Saved {outcome.result.dayCount} day{outcome.result.dayCount > 1 ? "s" : ""} ·{" "}
          {outcome.result.sessionCount} session{outcome.result.sessionCount === 1 ? "" : "s"} ·{" "}
          {outcome.result.activityCount} activities
          {outcome.result.schemaVersion !== "1.0" &&
            ` · ${outcome.result.entryCount} approved entr${outcome.result.entryCount === 1 ? "y" : "ies"}`}{" "}
          ({formatBytes(outcome.result.bytes)}) to <span className="font-mono">{outcome.result.path}</span>
        </p>
      )}
      {outcome?.kind === "saved" && reviewNote(outcome.result) && (
        <p className="mt-1 rounded-md bg-amber-50 p-2 text-xs text-amber-900" data-review-note>
          {reviewNote(outcome.result)}
        </p>
      )}
      {outcome?.kind === "error" && (
        <p role="alert" className="mt-3 rounded-md bg-rose-50 p-2 text-rose-900">
          Export failed: {outcome.message}
        </p>
      )}
    </section>
  );
}
