//! Inputs of the day review (ADR-0018, Stages 9.3 and 9.4): everything the correlation
//! engine reads for one day, including your decisions, read only. Nothing is written.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use rusqlite::Connection;
use worklog_core::{Activity, DayRecords, DayWindow, PrivacyPolicy, StoreError};
use worklog_correlation::{Allocation, CategoryRule, EVIDENCE_WINDOW_AFTER, EvidenceMarker};
use worklog_evidence::{
    EvidenceUid, ProjectResolution, UpstreamStatus, WindowActivityEvidence, WindowContext,
    WindowContextResolver,
};

use crate::allocations::allocations_touching_in;
use crate::category_rules::rules;
use crate::evidence::current_evidence_between_in;
use crate::reporting::record_snapshot_in;
use crate::store::SqliteStore;

/// What [`worklog_correlation::build_day_review`] needs for one day.
#[derive(Debug, Clone)]
pub struct DayReviewData {
    /// Rows overlapping the day, privacy-filtered with the current policy.
    pub records: DayRecords,
    /// The window context of each activity (ADR-0017).
    pub contexts: Vec<WindowContext>,
    /// Every category rule.
    pub rules: Vec<CategoryRule>,
    /// Evidence that occurred from the day's start to [`EVIDENCE_WINDOW_AFTER`] after
    /// its end, or `None` when it could not be read (the review is shown without it).
    pub evidence: Option<Vec<EvidenceMarker>>,
    /// Your decisions of the day or touching it, any status.
    pub allocations: Vec<Allocation>,
}

impl SqliteStore {
    /// Reads the day review inputs for `day`, all in one read transaction.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure of the activity rows, mappings, rules or
    /// decisions. Evidence failures do not fail the read: they give `evidence: None`.
    pub fn day_review_data(&self, day: &DayWindow) -> Result<DayReviewData, StoreError> {
        self.read_snapshot(|conn| self.day_review_data_in(conn, day))
    }

    /// [`Self::day_review_data`] on `conn` (this store's connection or its open
    /// transaction), without a transaction of its own.
    pub(crate) fn day_review_data_in(
        &self,
        conn: &Connection,
        day: &DayWindow,
    ) -> Result<DayReviewData, StoreError> {
        let (start, end) = (day.start, day.end);
        let snapshot = record_snapshot_in(conn, start, end)?;
        let resolver = self.window_context_resolver()?;
        let contexts = contexts_of(&snapshot.policy, &snapshot.records.activities, &resolver);
        let evidence = self.evidence_or_unavailable(conn, start, end + EVIDENCE_WINDOW_AFTER);
        Ok(DayReviewData {
            records: snapshot.records,
            contexts,
            rules: rules(conn)?,
            evidence,
            allocations: allocations_touching_in(conn, day)?,
        })
    }

    /// Your evidence of `[start, end)` ([`Self::evidence_markers_in`]), or `None` when
    /// it could not be read: the review is then shown without it.
    pub(crate) fn evidence_or_unavailable(
        &self,
        conn: &Connection,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Option<Vec<EvidenceMarker>> {
        match self.evidence_markers_in(conn, start, end) {
            Ok(markers) => Some(markers),
            Err(err) => {
                tracing::warn!(error = %err, "evidence unavailable for the day review");
                None
            }
        }
    }

    /// Your current evidence that occurred in `[start, end)`, with its project. Project
    /// resolution reads on `self.conn`, the connection `conn` belongs to, so it is part
    /// of the same transaction.
    fn evidence_markers_in(
        &self,
        conn: &Connection,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<Vec<EvidenceMarker>, StoreError> {
        let stored = current_evidence_between_in(conn, start, end)?;
        if stored.is_empty() {
            return Ok(Vec::new());
        }
        let projects: HashMap<EvidenceUid, ProjectResolution> =
            self.resolve_all_projects()?.into_iter().collect();
        Ok(stored
            .into_iter()
            .filter(|s| s.revision.actor().is_me())
            .map(|s| {
                let uid = s.revision.item().uid().clone();
                let project = match projects.get(&uid) {
                    Some(ProjectResolution::Resolved(association)) => Some(association.project),
                    _ => None,
                };
                EvidenceMarker {
                    kind: s.revision.item().kind(),
                    occurred_at: s.revision.occurred_at(),
                    mine: true,
                    project,
                    upstream_present: s.state.upstream == UpstreamStatus::Present,
                    uid,
                }
            })
            .collect())
    }
}

/// The window context of each activity (ADR-0017), in the order of `activities`.
pub(crate) fn contexts_of(
    policy: &PrivacyPolicy,
    activities: &[Activity],
    resolver: &WindowContextResolver,
) -> Vec<WindowContext> {
    activities
        .iter()
        .map(|activity| {
            let evidence = WindowActivityEvidence::from_stored(policy, activity.clone());
            resolver.resolve(&evidence, evidence.activity_id())
        })
        .collect()
}
