// The Review card on Today (UI Stage U4): what is left to review on the selected date,
// with one button into the Review page. Only reads; every decision is made on Review.
import { ArrowRight, CalendarCheck2, CheckCircle2 } from "lucide-react";
import type { ReviewSummary } from "../hooks/useReviewSummary";
import { formatDuration } from "../lib/format";
import { Button, Card, CardBody, CardHeader, Skeleton } from "../ui";

function plural(n: number, word: string): string {
  return `${n} ${word}${n === 1 ? "" : "s"}`;
}

export function ReviewCard({
  summary,
  error,
  onRetry,
  onOpen,
}: {
  summary: ReviewSummary | null;
  error: string | null;
  onRetry: () => void;
  onOpen: () => void;
}) {
  let body;
  if (!summary && error) {
    body = (
      <div className="space-y-3">
        <p className="text-base text-muted">The review for this day could not be loaded.</p>
        <Button size="sm" onClick={onRetry}>
          Retry
        </Button>
      </div>
    );
  } else if (!summary) {
    body = (
      <div className="space-y-2" aria-busy="true" aria-label="Loading">
        <Skeleton className="h-7 w-32" />
        <Skeleton className="h-4 w-48" />
        <Skeleton className="mt-4 h-2 w-full" />
      </div>
    );
  } else if (!summary.hasActivity) {
    body = <p className="text-base text-muted">Nothing to review: no activity was recorded on this day.</p>;
  } else {
    const share = summary.inEntriesMs + summary.toReviewMs;
    const done = summary.pending === 0 && summary.drafts === 0;
    body = (
      <>
        {done ? (
          <div className="flex items-start gap-3">
            <CheckCircle2 size={22} className="mt-1 shrink-0 text-success" aria-hidden />
            <div>
              <p className="text-lg font-semibold text-fg">Day reviewed</p>
              <p className="text-sm text-muted">
                {summary.approved > 0
                  ? `${summary.approved} approved ${summary.approved === 1 ? "entry" : "entries"}; approved entries go into the export.`
                  : "No suggestions left."}
              </p>
            </div>
          </div>
        ) : (
          <div>
            <p className="text-2xl font-semibold text-fg tabular-nums">
              {summary.pending > 0 ? plural(summary.pending, "suggestion") : plural(summary.drafts, "draft")}
            </p>
            <p className="text-sm text-muted">
              {summary.pending > 0
                ? `${formatDuration(summary.toReviewMs)} to review`
                : "not yet approved; only approved entries are exported"}
              {summary.pending > 0 && summary.drafts > 0 && ` · ${plural(summary.drafts, "draft")} to approve`}
            </p>
          </div>
        )}
        {share > 0 && (
          <div className="mt-4">
            <div
              className="h-2 overflow-hidden rounded-full bg-surface-2"
              role="meter"
              aria-label="Recorded activity in your entries"
              aria-valuemin={0}
              aria-valuemax={share}
              aria-valuenow={summary.inEntriesMs}
            >
              <div className="h-2 rounded-full bg-accent" style={{ width: `${(summary.inEntriesMs / share) * 100}%` }} />
            </div>
            <p className="mt-1.5 text-xs text-muted tabular-nums">
              {formatDuration(summary.inEntriesMs)} of {formatDuration(share)} in your entries
            </p>
          </div>
        )}
        <Button
          variant={done ? "secondary" : "primary"}
          className="mt-4 w-full"
          onClick={onOpen}
          icon={done ? undefined : <ArrowRight size={16} />}
        >
          {done ? "Open review" : "Review day"}
        </Button>
      </>
    );
  }

  return (
    <Card className="flex flex-col">
      <CardHeader title="Day review" icon={<CalendarCheck2 size={18} />} description="Nothing is approved without you." />
      <CardBody className="flex-1">{body}</CardBody>
    </Card>
  );
}
