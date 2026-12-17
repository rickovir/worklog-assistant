//! A day's activity time by suggested category (ADR-0018, Stage 9.2).
//!
//! Built on the [`DayLedger`], so each instant is counted once: activity time (stored
//! and live tail) is split into categories, conflicts, unclassified and excluded time.
//! Idle time is reported beside it and never categorized automatically.

use std::collections::{BTreeMap, HashMap};

use serde::Serialize;
use worklog_core::{Activity, ActivityId};

use crate::category::{
    ActivityCategory, CategoryClassifier, CategoryRuleId, CategorySuggestion, UnclassifiedReason,
};
use crate::ledger::{DayLedger, RowRef, SegmentKind};

/// Time of one category.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CategoryTime {
    /// The category (never `unclassified`).
    pub category: ActivityCategory,
    /// Milliseconds.
    pub ms: i64,
}

/// One activity of the day and the category its rules suggest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClassifiedActivity {
    /// The activity.
    pub activity_id: ActivityId,
    /// Milliseconds it owns in the day's ledger (including its live tail).
    pub ms: i64,
    /// The suggestion.
    pub suggestion: CategorySuggestion,
}

/// Time a rule matched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleTime {
    /// The rule.
    pub rule_id: CategoryRuleId,
    /// Milliseconds of activities it matched (also those in conflict).
    pub ms: i64,
}

/// Activity time by category for one day.
///
/// `activity_ms = Σ categories + conflict_ms + unclassified_ms + excluded_ms`, and
/// `activity_ms` is the ledger's stored plus live-tail activity time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DayCategories {
    /// Every category a rule can suggest, in display order, including zeros.
    pub categories: Vec<CategoryTime>,
    /// Matched by rules of different categories.
    pub conflict_ms: i64,
    /// Matched by no enabled rule.
    pub unclassified_ms: i64,
    /// Hidden by an exclude rule.
    pub excluded_ms: i64,
    /// All activity time.
    pub activity_ms: i64,
    /// Idle time (stored and live tail): visible, never categorized automatically.
    pub idle_ms: i64,
    /// Time each enabled rule matched, by rule id.
    pub rules: Vec<RuleTime>,
    /// The day's activities in time order of their first segment.
    pub activities: Vec<ClassifiedActivity>,
}

/// Classifies the activity time of `ledger`. `activities` are the privacy-filtered rows
/// the ledger was built from.
#[must_use]
pub fn classify_day(
    ledger: &DayLedger,
    activities: &[Activity],
    classifier: &CategoryClassifier,
) -> DayCategories {
    let details: HashMap<ActivityId, &Activity> = activities.iter().map(|a| (a.id, a)).collect();

    // Owned time per activity, in order of first appearance in the ledger.
    let mut order: Vec<ActivityId> = Vec::new();
    let mut owned: HashMap<ActivityId, i64> = HashMap::new();
    let mut idle_ms = 0;
    for segment in &ledger.segments {
        let activity = match segment.kind {
            SegmentKind::Activity { activity_id, .. }
            | SegmentKind::LiveTail {
                extends: RowRef::Activity(activity_id),
                ..
            } => activity_id,
            SegmentKind::Idle { .. }
            | SegmentKind::LiveTail {
                extends: RowRef::Idle(_),
                ..
            } => {
                idle_ms += segment.duration_ms;
                continue;
            }
            SegmentKind::UnrecordedGap { .. } | SegmentKind::NotTracking => continue,
        };
        let entry = owned.entry(activity).or_insert_with(|| {
            order.push(activity);
            0
        });
        *entry += segment.duration_ms;
    }

    let mut by_category: BTreeMap<ActivityCategory, i64> = BTreeMap::new();
    let mut rules: BTreeMap<CategoryRuleId, i64> = BTreeMap::new();
    let (mut conflict_ms, mut unclassified_ms, mut excluded_ms, mut activity_ms) = (0, 0, 0, 0);
    let mut classified = Vec::with_capacity(order.len());
    for id in order {
        let ms = owned.get(&id).copied().unwrap_or(0);
        let suggestion = details.get(&id).map_or(
            CategorySuggestion::Unclassified {
                reason: UnclassifiedReason::NoMatch {
                    title_checked: false,
                },
            },
            |activity| classifier.classify(&activity.details),
        );
        activity_ms += ms;
        match &suggestion {
            CategorySuggestion::Classified { category, .. } => {
                *by_category.entry(*category).or_default() += ms;
            }
            CategorySuggestion::Conflict { .. } => conflict_ms += ms,
            CategorySuggestion::Unclassified {
                reason: UnclassifiedReason::Excluded,
            } => excluded_ms += ms,
            CategorySuggestion::Unclassified { .. } => unclassified_ms += ms,
        }
        for rule in suggestion.rules() {
            *rules.entry(*rule).or_default() += ms;
        }
        classified.push(ClassifiedActivity {
            activity_id: id,
            ms,
            suggestion,
        });
    }

    DayCategories {
        categories: ActivityCategory::ALL
            .into_iter()
            .filter(|c| c.is_rule_target())
            .map(|category| CategoryTime {
                category,
                ms: by_category.get(&category).copied().unwrap_or(0),
            })
            .collect(),
        conflict_ms,
        unclassified_ms,
        excluded_ms,
        activity_ms,
        idle_ms,
        rules: rules
            .into_iter()
            .map(|(rule_id, ms)| RuleTime { rule_id, ms })
            .collect(),
        activities: classified,
    }
}
