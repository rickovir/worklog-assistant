//! Operational sync metadata (ADR-0008). Everything here may change on every sync and is
//! **never** part of an [`EvidenceRevision`] or its content hash: re-seeing an item
//! updates this state and nothing else.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::evidence::{ContentHash, EvidenceRevision, EvidenceUid};
use crate::git::CommitSha;
use crate::repository::LocalCloneId;

/// Row id of a sync run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SyncRunId(pub i64);

text_enum!(
    /// State of a sync run.
    SyncRunStatus {
        /// Still running (or the process stopped before finishing it).
        Running => "running",
        /// Finished; every cursor it covered moved forward.
        Ok => "ok",
        /// Finished with gaps (for example incomplete search results); cursors for the
        /// incomplete parts did not move.
        Partial => "partial",
        /// Failed; no cursor moved.
        Failed => "failed",
    }
);

/// Whether an item is still returned by its source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "type")]
pub enum UpstreamStatus {
    /// Returned by the latest sync that covered it.
    Present,
    /// Not returned since this time (deleted or no longer visible upstream). The item and
    /// its revisions are kept; a sync never deletes evidence.
    NotSeenSince {
        /// First sync that no longer returned it.
        since: DateTime<Utc>,
    },
}

/// What storing an observed revision means for an item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RevisionOutcome {
    /// First time this item is seen: insert item and revision.
    NewItem,
    /// New content: insert a revision and make it current.
    NewRevision,
    /// Content equals an earlier, non-current revision: make that one current again,
    /// insert nothing.
    RevertedToKnown,
    /// Content equals the current revision: only sync state changes.
    Unchanged,
}

impl RevisionOutcome {
    /// Decides the outcome from the hashes already stored for the item (empty for an
    /// unknown item) and the item's current revision.
    #[must_use]
    pub fn decide(
        stored_hashes: &[ContentHash],
        current: Option<&ContentHash>,
        observed: &EvidenceRevision,
    ) -> Self {
        let hash = observed.content_hash();
        if stored_hashes.is_empty() {
            Self::NewItem
        } else if current == Some(hash) {
            Self::Unchanged
        } else if stored_hashes.contains(hash) {
            Self::RevertedToKnown
        } else {
            Self::NewRevision
        }
    }

    /// Whether a revision row has to be inserted.
    #[must_use]
    pub fn inserts_revision(self) -> bool {
        matches!(self, Self::NewItem | Self::NewRevision)
    }
}

/// Mutable bookkeeping for one stored item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvidenceSyncState {
    /// The item.
    pub uid: EvidenceUid,
    /// Hash of the revision that is current.
    pub current_revision: ContentHash,
    /// Last time a sync returned the item.
    pub last_seen_at: DateTime<Utc>,
    /// The sync run that last returned it; `None` once that run's log was removed.
    pub last_seen_run: Option<SyncRunId>,
    /// Whether it is still returned upstream.
    pub upstream: UpstreamStatus,
}

impl EvidenceSyncState {
    /// State after the first sighting of an item.
    #[must_use]
    pub fn first_seen(revision: &EvidenceRevision, run: SyncRunId, at: DateTime<Utc>) -> Self {
        Self {
            uid: revision.item().uid().clone(),
            current_revision: revision.content_hash().clone(),
            last_seen_at: at,
            last_seen_run: Some(run),
            upstream: UpstreamStatus::Present,
        }
    }

    /// Records that a sync returned the item again, with `revision` as its content.
    pub fn seen_again(&mut self, revision: &EvidenceRevision, run: SyncRunId, at: DateTime<Utc>) {
        self.current_revision = revision.content_hash().clone();
        self.last_seen_at = self.last_seen_at.max(at);
        self.last_seen_run = Some(run);
        self.upstream = UpstreamStatus::Present;
    }

    /// Records that a sync covering the item's scope no longer returned it. The first
    /// such time is kept.
    pub fn not_seen(&mut self, at: DateTime<Utc>) {
        if self.upstream == UpstreamStatus::Present {
            self.upstream = UpstreamStatus::NotSeenSince { since: at };
        }
    }
}

/// A commit was seen in a clone on a ref at a sync. Branches move and clones come and go,
/// so this is sync data, not part of the commit.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloneSighting {
    /// The commit.
    pub commit: CommitSha,
    /// The clone it was reachable in.
    pub clone: LocalCloneId,
    /// The ref it was reachable from (`refs/heads/main`, `HEAD` for a detached HEAD).
    pub ref_name: String,
    /// When.
    pub seen_at: DateTime<Utc>,
}
