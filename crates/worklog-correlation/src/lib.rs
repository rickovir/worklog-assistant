//! Time correlation for Worklog Assistant (ADR-0018).
//!
//! Stage 9.1 provides the **day ledger**: a pure, deterministic account of every
//! millisecond of a local day, built from the stored sessions, activities and idle
//! periods (already privacy-filtered on read), the tracker's gap threshold and the live
//! tail. It separates observed time (activity and idle) from unobserved time (unrecorded
//! gaps, not tracking), counts overlapping rows once and reports them as anomalies, and
//! reconciles its totals with the dashboard's.
//!
//! Stage 9.2 adds **activity categories**: rules you write (an application or a title
//! keyword mapped to a category) suggest a category for activity time, after privacy.
//! Nothing matches by default, conflicts are never decided, and idle time is never
//! categorized automatically.
//!
//! Nothing here does I/O, reads a clock or writes. Evidence correlation and allocations
//! come in later stages and build on the ledger.
#![forbid(unsafe_code)]

mod allocation;
mod category;
mod day_categories;
mod invariants;
mod ledger;
mod reconcile;
mod review;

pub use allocation::{
    Allocation, AllocationBasis, AllocationChange, AllocationId, AllocationOrigin,
    AllocationStatus, MAX_NOTE_CHARS, Slice, SliceBasis, SliceReader, SliceReading,
    UnobservedRange, split_slices_at, validate_shape,
};
pub use category::{
    ActivityCategory, CategoryClassifier, CategoryPattern, CategoryRule, CategoryRuleError,
    CategoryRuleId, CategorySuggestion, MAX_PATTERN_CHARS, MIN_TITLE_KEYWORD_CHARS, RuleMatchKind,
    RuleOrigin, STARTER_RULES, StarterRule, UnclassifiedReason,
};
pub use day_categories::{CategoryTime, ClassifiedActivity, DayCategories, RuleTime, classify_day};
pub use invariants::LedgerViolation;
pub use ledger::{
    Anomaly, ClaimRef, DayLedger, LedgerSegment, LedgerSession, LedgerTotals, Observation,
    ObservationTotals, ObservedSpan, RowRef, SegmentKind, build_day_ledger,
};
pub use reconcile::{Agreement, Metric, MetricComparison, Reconciliation, reconcile};
pub use review::{
    AllocationView, AmbiguityCode, Confidence, DayReview, ENGINE_VERSION, EVIDENCE_WINDOW_AFTER,
    EvidenceMarker, EvidenceMarkerView, ExcludedTime, Explanation, FRAGMENTED_SWITCHES_PER_HOUR,
    IdleTime, Interleaved, MAX_IDLE_WITHIN, MAX_INTERLEAVED_ACTIVE, MIN_FRAGMENTED_SPAN,
    REPEATED_BASIS_ATOMS, ReviewInput, ReviewTotals, SHORT_ATOM, SuggestedCategory,
    SuggestedProject, Suggestion, SuggestionConfidence, SuggestionMember, UnresolvedCode,
    build_day_review,
};
