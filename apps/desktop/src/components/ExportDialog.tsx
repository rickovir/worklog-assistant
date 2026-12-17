// JSON export (ADR-0007; UI Stage U6): one day or a range of up to 31 days, in a dialog
// opened from the sidebar and the Review page. The file location is chosen in the native
// Save dialog opened by the backend; this dialog never handles paths other than
// displaying the result. With "Include approved entries" (ADR-0019, on by default) the
// file is schema 1.1 with your approved Day review entries; off, it is 1.0.
import { useEffect, useState } from "react";
import { CalendarRange, CheckCircle2, Download, FileJson, ShieldCheck } from "lucide-react";
import { api, errorMessage, type ExportResult, type PrivacyPolicy } from "../api";
import { formatBytes, formatLongDate, inclusiveDays } from "../lib/format";
import { Banner, Button, Dialog, Field, Input, SegmentedControl, Switch, useToast } from "../ui";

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

function plural(n: number, one: string, many = `${one}s`): string {
  return `${n} ${n === 1 ? one : many}`;
}

function Saved({ result }: { result: ExportResult }) {
  const counts = [
    plural(result.dayCount, "day"),
    plural(result.sessionCount, "session"),
    plural(result.activityCount, "activity", "activities"),
    ...(result.schemaVersion !== "1.0" ? [plural(result.entryCount, "approved entry", "approved entries")] : []),
    formatBytes(result.bytes),
  ];
  return (
    <div role="status" className="rounded-lg border border-success/30 bg-success-soft p-4" data-export-result>
      <p className="flex items-center gap-2 font-semibold text-success">
        <CheckCircle2 size={18} aria-hidden /> Export saved
      </p>
      <p className="mt-1 text-sm text-fg">{counts.join(" · ")}</p>
      <p className="mt-2 font-mono text-xs break-all text-muted">{result.path}</p>
    </div>
  );
}

export function ExportDialog({
  open,
  onOpenChange,
  date,
  today,
  running,
  privacy,
  onGoToReview,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  date: string;
  today: string;
  running: boolean;
  privacy: PrivacyPolicy | null;
  onGoToReview: () => void;
}) {
  const toast = useToast();
  const [mode, setMode] = useState<"day" | "range">("day");
  const [start, setStart] = useState(date);
  const [end, setEnd] = useState(date);
  // Decision E (ADR-0019): on by default; off writes the unchanged 1.0 file.
  const [includeEntries, setIncludeEntries] = useState(true);
  const [busy, setBusy] = useState(false);
  const [outcome, setOutcome] = useState<Outcome>(null);

  // Each opening starts from the selected day with no old result.
  useEffect(() => {
    if (!open) return;
    setStart(date);
    setEnd(date);
    setOutcome(null);
  }, [open, date]);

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
      if (result) {
        setOutcome({ kind: "saved", result });
        toast.success("Export saved", `${plural(result.dayCount, "day")} · ${formatBytes(result.bytes)}`);
      }
    } catch (e) {
      setOutcome({ kind: "error", message: errorMessage(e) });
    } finally {
      setBusy(false);
    }
  }

  const note = outcome?.kind === "saved" ? reviewNote(outcome.result) : null;

  return (
    <Dialog
      open={open}
      onOpenChange={(o) => !busy && onOpenChange(o)}
      title="Export JSON"
      description="Save recorded activity and your approved entries to a file you choose."
      footer={
        <>
          <Button onClick={() => onOpenChange(false)} disabled={busy}>
            {outcome?.kind === "saved" ? "Done" : "Cancel"}
          </Button>
          <Button
            variant="primary"
            icon={<Download size={16} />}
            loading={busy}
            disabled={invalid !== null}
            onClick={() => void runExport()}
          >
            {busy ? "Exporting…" : outcome?.kind === "saved" ? "Export again…" : "Export…"}
          </Button>
        </>
      }
    >
      <div className="space-y-5" aria-label="Export JSON">
        <div>
          <SegmentedControl
            label="What to export"
            value={mode}
            onChange={setMode}
            options={[
              { value: "day", label: "This day", icon: <FileJson size={14} /> },
              { value: "range", label: "Date range", icon: <CalendarRange size={14} /> },
            ]}
          />
          {mode === "day" ? (
            <p className="mt-2 text-sm text-muted">{formatLongDate(date)}</p>
          ) : (
            <div className="mt-3 flex flex-wrap items-end gap-3">
              <Field label="First day">
                <Input type="date" className="w-40" value={start} max={today} disabled={busy} onChange={(e) => setStart(e.target.value)} />
              </Field>
              <Field label="Last day">
                <Input type="date" className="w-40" value={end} max={today} disabled={busy} onChange={(e) => setEnd(e.target.value)} />
              </Field>
              {!invalid && <p className="mb-2 text-sm text-muted">{plural(days, "day")}</p>}
            </div>
          )}
          {invalid && <p className="mt-2 text-sm text-danger-text">{invalid}</p>}
        </div>

        <Switch
          checked={includeEntries}
          disabled={busy}
          onCheckedChange={setIncludeEntries}
          label="Include approved entries"
          description={
            includeEntries
              ? "Schema 1.1: approved entries are included with their notes. Drafts are counted but not exported."
              : "Schema 1.0: only recorded activity is exported."
          }
        />

        <div className="flex gap-3 rounded-lg bg-surface-2 px-4 py-3 text-sm text-muted">
          <ShieldCheck size={18} className="mt-0.5 shrink-0 text-accent-text" aria-hidden />
          <div className="space-y-1">
            <p>{privacyNote(privacy)}</p>
            {running && to >= today && (
              <p>The running session is included up to its last saved checkpoint (at most 30 s ago).</p>
            )}
          </div>
        </div>

        {outcome?.kind === "saved" && <Saved result={outcome.result} />}
        {note && (
          <div data-review-note>
            <Banner
              tone="warn"
              action={
                <Button
                  size="sm"
                  onClick={() => {
                    onOpenChange(false);
                    onGoToReview();
                  }}
                >
                  Go to Review
                </Button>
              }
            >
              {note}
            </Banner>
          </div>
        )}
        {outcome?.kind === "error" && (
          <Banner tone="danger" title="Export failed">
            {outcome.message}
          </Banner>
        )}
      </div>
    </Dialog>
  );
}
