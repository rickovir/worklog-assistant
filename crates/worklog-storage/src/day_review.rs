//! Inputs of the day review (ADR-0018, Stages 9.3 and 9.4): everything the correlation
//! engine reads for one day, including your decisions, read only. Nothing is written.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use worklog_core::{DayRecords, DayWindow, StoreError};
use worklog_correlation::{Allocation, CategoryRule, EVIDENCE_WINDOW_AFTER, EvidenceMarker};
use worklog_evidence::{
    EvidenceUid, ProjectResolution, UpstreamStatus, WindowActivityEvidence, WindowContext,
};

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
    /// Reads the day review inputs for `day`.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure of the activity rows, mappings, rules or
    /// decisions. Evidence failures do not fail the read: they give `evidence: None`.
    pub fn day_review_data(&self, day: &DayWindow) -> Result<DayReviewData, StoreError> {
        let (start, end) = (day.start, day.end);
        let snapshot = self.export_snapshot(start, end)?;
        let resolver = self.window_context_resolver()?;
        let contexts = snapshot
            .records
            .activities
            .iter()
            .map(|activity| {
                let evidence =
                    WindowActivityEvidence::from_stored(&snapshot.policy, activity.clone());
                resolver.resolve(&evidence, evidence.activity_id())
            })
            .collect();
        let evidence = match self.evidence_markers(start, end + EVIDENCE_WINDOW_AFTER) {
            Ok(markers) => Some(markers),
            Err(err) => {
                tracing::warn!(error = %err, "evidence unavailable for the day review");
                None
            }
        };
        Ok(DayReviewData {
            records: snapshot.records,
            contexts,
            rules: self.category_rules()?,
            evidence,
            allocations: self.allocations_touching(day)?,
        })
    }

    /// Your current evidence that occurred in `[start, end)`, with its project.
    fn evidence_markers(
        &self,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<Vec<EvidenceMarker>, StoreError> {
        let stored = self.current_evidence_between(start, end)?;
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
