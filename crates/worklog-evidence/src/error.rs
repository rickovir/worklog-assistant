//! Errors raised when building evidence domain values.
//!
//! Messages never echo the rejected input: a remote URL may embed a password, an email or
//! login belongs to a person, and errors end up in logs (ADR-0009).

use crate::evidence::EvidenceKind;

/// A value violated an evidence-model invariant.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EvidenceError {
    /// Not a 40- or 64-character hexadecimal commit hash.
    #[error("invalid commit hash")]
    InvalidCommitSha,
    /// Not an email address of the form `local@domain`.
    #[error("invalid email address")]
    InvalidEmail,
    /// A login was empty, contained whitespace, or contained `@` (it could be an email).
    #[error("invalid login")]
    InvalidLogin,
    /// A remote URL could not be normalised into a repository identity.
    #[error("unsupported remote URL: {reason}")]
    InvalidRemoteUrl {
        /// Why it was rejected (never the URL itself).
        reason: &'static str,
    },
    /// A GitLab base URL was not a plain `https://host[:port][/]` URL.
    #[error("invalid GitLab instance URL: {reason}")]
    InvalidInstanceUrl {
        /// Why it was rejected.
        reason: &'static str,
    },
    /// An evidence link was not an `https` URL without credentials.
    #[error("invalid evidence URL: {reason}")]
    InvalidUrl {
        /// Why it was rejected.
        reason: &'static str,
    },
    /// A project alias was empty, too long, or not usable for its kind.
    #[error("invalid project alias: {reason}")]
    InvalidAlias {
        /// Why it was rejected, phrased for the person entering it.
        reason: &'static str,
    },
    /// A local clone path or remote name was empty.
    #[error("invalid local clone: {reason}")]
    InvalidClone {
        /// Why it was rejected.
        reason: &'static str,
    },
    /// The attributes do not belong to the item's kind.
    #[error("attributes do not match evidence kind {kind}")]
    KindMismatch {
        /// The item's kind.
        kind: EvidenceKind,
    },
    /// A commit was not authored by one of your enabled identities.
    #[error("commit is not authored by an enabled self identity")]
    NotSelfAuthored,
    /// The actor is not allowed for this kind (a commit must be yours).
    #[error("actor not allowed for {kind}")]
    ActorNotAllowed {
        /// The item's kind.
        kind: EvidenceKind,
    },
    /// A body was attached to evidence whose author is someone else.
    #[error("a body may only be stored for your own {kind}")]
    BodyNotAllowed {
        /// The item's kind.
        kind: EvidenceKind,
    },
    /// The kind requires a remote repository and none (or a local-only one) was given.
    #[error("{kind} requires a remote repository")]
    RemoteRepositoryRequired {
        /// The item's kind.
        kind: EvidenceKind,
    },
    /// The kind must not carry a repository (commits: see clone sightings).
    #[error("{kind} must not carry a repository")]
    RepositoryNotAllowed {
        /// The item's kind.
        kind: EvidenceKind,
    },
    /// A review's occurrence time differs from its submission time.
    #[error("a review occurs when it is submitted")]
    ReviewTimeMismatch,
    /// An unapproval without a system note as its source.
    #[error("an unapproval can only come from a system note")]
    UnapprovalWithoutNote,
    /// A review state the model does not know.
    #[error("unknown review state")]
    UnknownReviewState,
    /// A span ends before it starts.
    #[error("end is before start")]
    EndBeforeStart,
    /// A stored revision's hash does not match its content.
    #[error("content hash does not match revision content")]
    HashMismatch,
    /// A stored revision uses a format this build does not read.
    #[error("unsupported revision format version {found}")]
    UnsupportedFormat {
        /// The stored format version.
        found: u16,
    },
}
