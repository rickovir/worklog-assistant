// What is left to review on a date, for the Review card on Today and the sidebar badge
// (docs/proposals/phase-ui-revamp.md §4, decision B). Uses the existing get_day_review
// command; reloads when the date or `refreshKey` changes, never on a timer. While the window
// is hidden it waits, and showing the window reloads once.
import { useCallback, useEffect, useRef, useState } from "react";
import { api, errorMessage } from "../api";
import { useWindowVisible } from "./useWindowVisible";

export interface ReviewSummary {
  date: string;
  /** Suggestions not rejected: what is left to accept or reject. */
  pending: number;
  toReviewMs: number;
  inEntriesMs: number;
  drafts: number;
  approved: number;
  /** Any activity recorded on this date at all. */
  hasActivity: boolean;
}

export function useReviewSummary(date: string, refreshKey: unknown) {
  const [summary, setSummary] = useState<ReviewSummary | null>(null);
  const [error, setError] = useState<string | null>(null);
  const request = useRef(0);
  const visible = useWindowVisible();

  const load = useCallback(async () => {
    const id = ++request.current;
    setError(null);
    try {
      const review = await api.getDayReview(date);
      if (id !== request.current) return;
      const t = review.totals;
      const statuses = review.allocations.map((v) => v.allocation.status);
      setSummary({
        date,
        pending: review.suggestions.filter((s) => !s.rejected).length,
        toReviewMs: t.suggestedMs,
        inEntriesMs: t.allocatedActivityMs,
        drafts: statuses.filter((s) => s === "draft").length,
        approved: statuses.filter((s) => s === "approved").length,
        hasActivity: t.suggestedMs + t.excludedMs + t.allocatedActivityMs + t.idleMs + t.allocatedIdleMs > 0,
      });
    } catch (e) {
      if (id === request.current) setError(errorMessage(e));
    }
  }, [date]);

  useEffect(() => {
    if (visible) void load();
  }, [visible, load, refreshKey]);

  // Only a summary of the requested date counts; one of the previous date is stale.
  return { summary: summary?.date === date ? summary : null, error, reload: load };
}
