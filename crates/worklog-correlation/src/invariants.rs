//! The accounting invariants every [`DayLedger`] satisfies, checkable at any time.

use thiserror::Error;

use crate::ledger::{DayLedger, LedgerTotals, SegmentKind, add_segment};

/// A broken accounting invariant. Only a bug produces one.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum LedgerViolation {
    /// The first segment does not start at the start of the day, or the last does not end
    /// at its end.
    #[error("the segments do not cover the day window from start to end")]
    DoesNotCoverWindow,
    /// A segment does not start where the previous one ended.
    #[error("segment {index} does not start where the previous segment ended")]
    NotContiguous {
        /// Index of the segment.
        index: usize,
    },
    /// A segment is empty, or its duration disagrees with its bounds.
    #[error("segment {index} has an invalid duration")]
    InvalidDuration {
        /// Index of the segment.
        index: usize,
    },
    /// Two neighbouring segments have the same owner and should be one.
    #[error("segments {index} and {next} have the same owner", next = index + 1)]
    NotMerged {
        /// Index of the first segment.
        index: usize,
    },
    /// The segments do not add up to the window length.
    #[error("segments add up to {segments_ms} ms but the window is {window_ms} ms")]
    SumMismatch {
        /// Sum of segment durations.
        segments_ms: i64,
        /// Window length.
        window_ms: i64,
    },
    /// The stored totals disagree with the segments.
    #[error("totals do not match the segments")]
    TotalsMismatch,
}

impl DayLedger {
    /// Checks the accounting invariants:
    /// - the segments start at the day's start, end at its end, touch and never overlap;
    /// - every segment is non-empty and its duration equals its bounds;
    /// - neighbours with the same owner are merged;
    /// - the durations add up to the window length to the millisecond;
    /// - the totals are exactly the sums of the segments, and the partition
    ///   `window = observed + live tail + unrecorded + short gaps + not tracking` holds.
    ///
    /// # Errors
    /// The first [`LedgerViolation`] found.
    pub fn check(&self) -> Result<(), LedgerViolation> {
        let window_ms = (self.day.end - self.day.start).num_milliseconds().max(0);
        match (self.segments.first(), self.segments.last()) {
            (Some(first), Some(last)) => {
                if first.start != self.day.start || last.end != self.day.end {
                    return Err(LedgerViolation::DoesNotCoverWindow);
                }
            }
            _ if window_ms == 0 => {}
            _ => return Err(LedgerViolation::DoesNotCoverWindow),
        }

        let mut sum = 0;
        let mut recomputed = LedgerTotals::default();
        for (index, segment) in self.segments.iter().enumerate() {
            if segment.duration_ms <= 0
                || (segment.end - segment.start).num_milliseconds() != segment.duration_ms
            {
                return Err(LedgerViolation::InvalidDuration { index });
            }
            if let Some(next) = self.segments.get(index + 1) {
                if next.start != segment.end {
                    return Err(LedgerViolation::NotContiguous { index: index + 1 });
                }
                if same_owner(&segment.kind, &next.kind) {
                    return Err(LedgerViolation::NotMerged { index });
                }
            }
            sum += segment.duration_ms;
            add_segment(&mut recomputed, segment);
        }
        if sum != window_ms {
            return Err(LedgerViolation::SumMismatch {
                segments_ms: sum,
                window_ms,
            });
        }

        let totals = &self.totals;
        let partition = totals.observed.total_ms()
            + totals.live_tail.total_ms()
            + totals.unrecorded_ms
            + totals.short_gap_ms
            + totals.not_tracking_ms;
        if totals.window_ms != window_ms
            || partition != window_ms
            || totals.observed != recomputed.observed
            || totals.live_tail != recomputed.live_tail
            || totals.unrecorded_ms != recomputed.unrecorded_ms
            || totals.short_gap_ms != recomputed.short_gap_ms
            || totals.not_tracking_ms != recomputed.not_tracking_ms
        {
            return Err(LedgerViolation::TotalsMismatch);
        }
        Ok(())
    }
}

/// Same owner: the same row, the same live tail, a gap of the same session, or not
/// tracking. Gaps of one session are one segment whatever their length.
fn same_owner(a: &SegmentKind, b: &SegmentKind) -> bool {
    match (a, b) {
        (
            SegmentKind::UnrecordedGap { session_id: x, .. },
            SegmentKind::UnrecordedGap { session_id: y, .. },
        ) => x == y,
        _ => a == b,
    }
}
