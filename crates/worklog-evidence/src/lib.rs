//! Development evidence domain model for Worklog Assistant (ADR-0008, ADR-0009).
//!
//! Evidence is what local Git, GitHub and GitLab report about your work, plus recorded
//! window activity viewed through the current privacy policy. This crate defines its
//! identities, immutable revisions, privacy classes and the read-time interpretations
//! built on top of it (project associations). It does no I/O and has no SQLite, Tauri,
//! Windows, HTTP, Git or credential dependency.
//!
//! Ownership of the main types:
//! - [`EvidenceItem`] / [`EvidenceRevision`]: source evidence, immutable once built.
//! - [`EvidenceSyncState`] / [`CloneSighting`]: operational sync metadata, mutable and
//!   never part of a revision.
//! - [`RemoteRepository`] / [`LocalClone`]: repository identity, configured or discovered.
//! - [`IdentitySet`] / [`ProviderAccount`]: who "you" are.
//! - [`ProjectMap`] / [`ProjectAssociation`]: interpretations, computed when read.
//! - [`WindowActivityEvidence`]: window activity, built when read and never stored.
#![forbid(unsafe_code)]

/// Declares a fieldless enum with a stable lowercase text form used in storage and JSON.
macro_rules! text_enum {
    ($(#[$meta:meta])* $name:ident { $($(#[$vmeta:meta])* $variant:ident => $text:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, ::serde::Serialize, ::serde::Deserialize)]
        pub enum $name {
            // Serde uses exactly the stored text, so JSON and storage can never disagree.
            $($(#[$vmeta])* #[serde(rename = $text)] $variant),+
        }

        impl $name {
            /// Every variant, in declaration order.
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];

            /// Stable text form, as stored.
            #[must_use]
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $text),+
                }
            }
        }

        impl ::std::fmt::Display for $name {
            fn fmt(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl ::std::str::FromStr for $name {
            type Err = ::worklog_core::UnknownVariant;

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                match s {
                    $($text => Ok(Self::$variant),)+
                    other => Err(::worklog_core::UnknownVariant {
                        type_name: stringify!($name),
                        value: other.to_owned(),
                    }),
                }
            }
        }
    };
}

pub mod context;
pub mod error;
pub mod evidence;
pub mod git;
pub mod identity;
pub mod privacy;
pub mod project;
pub mod repository;
pub mod sync;
pub mod window;

pub use context::{
    AmbiguityReason, ContextBasis, ContextRepository, ContextResolution, MIN_STRONG_NAME_CHARS,
    MatchStrength, RepositoryHit, UnresolvedReason, WindowContext, WindowContextResolver,
};
pub use error::EvidenceError;
pub use evidence::{
    Actor, ApprovalAttributes, ApprovalSource, COMMON_FIELD_CLASSES, ChangeRequestAttributes,
    ChangeRequestCommit, ChangeRequestState, CommitAttributes, CommitFacts, Committer, ContentHash,
    EvidenceAttributes, EvidenceItem, EvidenceKind, EvidenceRevision, EvidenceUid, EvidenceUrl,
    FileChange, GitLabApprovalKey, OtherPerson, Provider, REVISION_FORMAT_VERSION,
    RequestedReviewer, ReviewAttributes, ReviewCommentAttributes, ReviewRequestAction,
    ReviewRequestAttributes, RevisionDraft, SubmittedReview, SubmittedReviewState,
};
pub use git::{CommitSha, Email};
pub use identity::{
    Authorship, EmailIdentity, IdentitySet, IdentitySource, ProviderAccount, github_noreply_emails,
};
pub use privacy::{Body, FieldClass, PrivacyClass, RetentionSettings};
pub use project::{
    AliasIndex, AliasKind, AliasMatch, AssociationBasis, ProjectAlias, ProjectAssociation,
    ProjectId, ProjectMap, ProjectResolution, folder_names,
};
pub use repository::{
    CodebaseSuggestion, GitLabInstance, HostedProvider, HostedRepository, LocalClone, LocalCloneId,
    RemoteRepository, RemoteRepositoryKey, RepositoryRef, RepositoryRelation,
};
pub use sync::{
    CloneSighting, EvidenceSyncState, RevisionOutcome, SyncRunId, SyncRunStatus, UpstreamStatus,
};
pub use window::WindowActivityEvidence;
