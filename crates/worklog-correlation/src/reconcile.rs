//! Reconciliation of a [`DayLedger`] with the dashboard's `DailySummary` for the same
//! inputs (ADR-0006). It explains differences; it never changes either side.

use serde::Serialize;
use worklog_core::DailySummary;

use crate::ledger::{Anomaly, DayLedger};

/// A quantity both reports compute.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Metric {
    /// Activity time (the ledger's stored activity plus live tail).
    Active,
    /// Idle time without input.
    Inactivity,
    /// Idle time with the workstation locked.
    Locked,
    /// Active plus idle.
    Tracked,
    /// Unrecorded gaps longer than the gap threshold.
    Unrecorded,
    /// Sessions overlapping the day.
    Sessions,
    /// Interrupted sessions.
    InterruptedSessions,
}

/// How a metric compares.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Agreement {
    /// Equal.
    Matches,
    /// The dashboard counts overlapping rows once per row; the difference is exactly the
    /// time the ledger discarded as overlap.
    DashboardCountsOverlapTwice,
    /// Different, and the day has overlapping sessions or rows, which the dashboard
    /// measures per session. Explained by those anomalies, not exactly computable.
    DiffersWithOverlaps,
    /// Different without an explanation: a defect in one of the two.
    Unexplained,
}

/// One metric in both reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MetricComparison {
    /// The metric.
    pub metric: Metric,
    /// The dashboard's value.
    pub dashboard: i64,
    /// The ledger's value.
    pub ledger: i64,
    /// The result.
    pub agreement: Agreement,
}

/// All compared metrics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Reconciliation {
    /// One entry per metric, in [`Metric`] order.
    pub metrics: Vec<MetricComparison>,
}

impl Reconciliation {
    /// No metric is [`Agreement::Unexplained`].
    #[must_use]
    pub fn is_explained(&self) -> bool {
        self.metrics
            .iter()
            .all(|m| m.agreement != Agreement::Unexplained)
    }

    /// Every metric matches exactly.
    #[must_use]
    pub fn matches_exactly(&self) -> bool {
        self.metrics
            .iter()
            .all(|m| m.agreement == Agreement::Matches)
    }
}

/// Compares `ledger` with the dashboard summary built from the same rows, threshold,
/// live tail and `now`.
#[must_use]
pub fn reconcile(ledger: &DayLedger, dashboard: &DailySummary) -> Reconciliation {
    let t = &ledger.totals;
    let has_overlaps = ledger.anomalies.iter().any(|a| {
        matches!(
            a,
            Anomaly::OverlappingRows { .. } | Anomaly::OverlappingSessions { .. }
        )
    });
    let counted = |ledger: i64, discarded: i64, dashboard: i64| {
        if dashboard == ledger {
            Agreement::Matches
        } else if discarded > 0 && dashboard == ledger + discarded {
            Agreement::DashboardCountsOverlapTwice
        } else {
            Agreement::Unexplained
        }
    };
    let exact = |ledger: i64, dashboard: i64| {
        if dashboard == ledger {
            Agreement::Matches
        } else if has_overlaps {
            Agreement::DiffersWithOverlaps
        } else {
            Agreement::Unexplained
        }
    };

    let active = t.observed.activity_ms + t.live_tail.activity_ms;
    let inactivity = t.observed.inactivity_ms + t.live_tail.inactivity_ms;
    let locked = t.observed.locked_ms + t.live_tail.locked_ms;
    let tracked = active + inactivity + locked;
    let d = &t.overlap_discarded;
    let metrics = vec![
        MetricComparison {
            metric: Metric::Active,
            dashboard: dashboard.active_ms,
            ledger: active,
            agreement: counted(active, d.activity_ms, dashboard.active_ms),
        },
        MetricComparison {
            metric: Metric::Inactivity,
            dashboard: dashboard.inactivity_ms,
            ledger: inactivity,
            agreement: counted(inactivity, d.inactivity_ms, dashboard.inactivity_ms),
        },
        MetricComparison {
            metric: Metric::Locked,
            dashboard: dashboard.locked_ms,
            ledger: locked,
            agreement: counted(locked, d.locked_ms, dashboard.locked_ms),
        },
        MetricComparison {
            metric: Metric::Tracked,
            dashboard: dashboard.tracked_ms,
            ledger: tracked,
            agreement: counted(tracked, d.total_ms(), dashboard.tracked_ms),
        },
        MetricComparison {
            metric: Metric::Unrecorded,
            dashboard: dashboard.unrecorded_ms,
            ledger: t.unrecorded_ms,
            agreement: exact(t.unrecorded_ms, dashboard.unrecorded_ms),
        },
        MetricComparison {
            metric: Metric::Sessions,
            dashboard: i64::from(dashboard.session_count),
            ledger: i64::from(t.session_count),
            agreement: exact_count(t.session_count, dashboard.session_count),
        },
        MetricComparison {
            metric: Metric::InterruptedSessions,
            dashboard: i64::from(dashboard.interrupted_count),
            ledger: i64::from(t.interrupted_count),
            agreement: exact_count(t.interrupted_count, dashboard.interrupted_count),
        },
    ];
    Reconciliation { metrics }
}

fn exact_count(ledger: u32, dashboard: u32) -> Agreement {
    if ledger == dashboard {
        Agreement::Matches
    } else {
        Agreement::Unexplained
    }
}
