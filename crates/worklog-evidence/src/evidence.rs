//! Source evidence (ADR-0008): items, immutable revisions, actors and typed attributes.
//!
//! - An [`EvidenceItem`] is identity only: uid, kind, provider, external id. It is built
//!   only by typed constructors, so a uid always agrees with its kind and provider.
//! - An [`EvidenceRevision`] is what the source said about an item at one point. Its
//!   fields are private, it has no mutating methods, and it is validated when built and
//!   again when deserialised. It is identified by a SHA-256 [`ContentHash`].
//! - Sync bookkeeping is deliberately absent here; see [`crate::sync`].

use std::fmt::{self, Write as _};

use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::EvidenceError;
use crate::git::{CommitSha, Email};
use crate::identity::{Authorship, IdentitySet, validate_login};
use crate::privacy::{Body, FieldClass, PrivacyClass};
use crate::repository::{GitLabInstance, RepositoryRef};

/// Format version of a revision's canonical form. Changing what is hashed requires a new
/// version.
pub const REVISION_FORMAT_VERSION: u16 = 1;

text_enum!(
    /// Where evidence comes from.
    Provider {
        /// A local Git clone, read with `git.exe` (ADR-0009).
        LocalGit => "local_git",
        /// github.com.
        GitHub => "github",
        /// A GitLab Self-Managed instance.
        GitLab => "gitlab",
        /// Recorded foreground-window activity (Phase 1), viewed when read.
        WindowsActivity => "windows_activity",
    }
);

text_enum!(
    /// What an evidence item is.
    EvidenceKind {
        /// A commit you authored (local Git only).
        Commit => "commit",
        /// A GitHub pull request.
        PullRequest => "pull_request",
        /// A GitLab merge request.
        MergeRequest => "merge_request",
        /// Someone was asked to review. Never a review.
        ReviewRequest => "review_request",
        /// A submitted GitHub review.
        Review => "review",
        /// A GitLab approval.
        Approval => "approval",
        /// A GitLab approval withdrawn.
        Unapproval => "unapproval",
        /// A review comment (GitHub) or a non-system note (GitLab).
        ReviewComment => "review_comment",
        /// Window activity, built when read and never stored.
        WindowActivity => "window_activity",
    }
);

const fn fc(field: &'static str, class: PrivacyClass) -> FieldClass {
    FieldClass { field, class }
}

use PrivacyClass::{Content as C, Descriptive as D, Identifier as I};

/// Fields every stored revision has, in addition to its kind's fields.
pub const COMMON_FIELD_CLASSES: &[FieldClass] = &[
    fc("uid", I),
    fc("externalId", I),
    fc("occurredAt", I),
    fc("repository", D),
    fc("url", D),
    fc("actor", D),
];

const COMMIT_FIELDS: &[FieldClass] = &[
    fc("sha", I),
    fc("parents", I),
    fc("authorEmail", D),
    fc("authorName", D),
    fc("committer.type", I),
    fc("committer.name", D),
    fc("committer.email", D),
    fc("authoredAt", I),
    fc("committedAt", I),
    fc("subject", D),
    fc("body", C),
    fc("files.path", D),
    fc("files.linesAdded", I),
    fc("files.linesRemoved", I),
];
const CHANGE_REQUEST_FIELDS: &[FieldClass] = &[
    fc("number", I),
    fc("title", D),
    fc("state", I),
    fc("draft", I),
    fc("createdAt", I),
    fc("updatedAt", I),
    fc("closedAt", I),
    fc("mergedAt", I),
    fc("sourceRepository", D),
    fc("sourceBranch", D),
    fc("targetBranch", D),
    fc("requestedReviewers", D),
    fc("commits", I),
    fc("commitsTruncated", I),
    fc("body", C),
];
const REVIEW_REQUEST_FIELDS: &[FieldClass] =
    &[fc("changeRequest", I), fc("reviewer", D), fc("action", I)];
const REVIEW_FIELDS: &[FieldClass] = &[
    fc("changeRequest", I),
    fc("state", I),
    fc("submittedAt", I),
    fc("body", C),
];
const APPROVAL_FIELDS: &[FieldClass] = &[fc("changeRequest", I), fc("source", I)];
const REVIEW_COMMENT_FIELDS: &[FieldClass] = &[
    fc("changeRequest", I),
    fc("review", I),
    fc("inReplyTo", I),
    fc("discussion", I),
    fc("path", D),
    fc("line", I),
    fc("updatedAt", I),
    fc("body", C),
];
const WINDOW_ACTIVITY_FIELDS: &[FieldClass] = &[
    fc("startedAt", I),
    fc("endedAt", I),
    fc("titleState", I),
    fc("processName", D),
    fc("executablePath", D),
    fc("windowTitle", D),
];

impl EvidenceKind {
    /// The providers that may produce this kind.
    #[must_use]
    pub const fn providers(self) -> &'static [Provider] {
        match self {
            Self::Commit => &[Provider::LocalGit],
            Self::PullRequest | Self::ReviewRequest | Self::Review => &[Provider::GitHub],
            Self::MergeRequest | Self::Approval | Self::Unapproval => &[Provider::GitLab],
            Self::ReviewComment => &[Provider::GitHub, Provider::GitLab],
            Self::WindowActivity => &[Provider::WindowsActivity],
        }
    }

    /// Whether items of this kind are persisted. Window activity is built when read.
    #[must_use]
    pub const fn is_stored(self) -> bool {
        !matches!(self, Self::WindowActivity)
    }

    /// Whether this kind is review **activity**: something a person actually did on a
    /// pull or merge request (a submitted review, an approval, an unapproval, a comment or
    /// discussion note). Review requests and requested reviewers are not activity, and
    /// activity never depends on a request having been recorded.
    #[must_use]
    pub const fn is_review_activity(self) -> bool {
        matches!(
            self,
            Self::Review | Self::Approval | Self::Unapproval | Self::ReviewComment
        )
    }

    /// The declared privacy class of every kind-specific field. Stored kinds also have
    /// [`COMMON_FIELD_CLASSES`].
    #[must_use]
    pub const fn field_classes(self) -> &'static [FieldClass] {
        match self {
            Self::Commit => COMMIT_FIELDS,
            Self::PullRequest | Self::MergeRequest => CHANGE_REQUEST_FIELDS,
            Self::ReviewRequest => REVIEW_REQUEST_FIELDS,
            Self::Review => REVIEW_FIELDS,
            Self::Approval | Self::Unapproval => APPROVAL_FIELDS,
            Self::ReviewComment => REVIEW_COMMENT_FIELDS,
            Self::WindowActivity => WINDOW_ACTIVITY_FIELDS,
        }
    }

    /// The highest class any field of this kind can have.
    #[must_use]
    pub fn max_privacy_class(self) -> PrivacyClass {
        self.field_classes()
            .iter()
            .chain(if self.is_stored() {
                COMMON_FIELD_CLASSES
            } else {
                &[]
            })
            .map(|f| f.class)
            .max()
            .unwrap_or(PrivacyClass::Identifier)
    }
}

/// Stable, deterministic identity of an evidence item (see ADR-0008 for every form).
/// Opaque: built only by [`EvidenceItem`] constructors and never parsed back.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct EvidenceUid(String);

impl EvidenceUid {
    /// Uid of a recorded window activity: `activity:<row id>`.
    #[must_use]
    pub fn window_activity(id: worklog_core::ActivityId) -> Self {
        Self(format!("activity:{id}"))
    }

    /// The uid text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for EvidenceUid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The key that makes a GitLab approval uid unique.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitLabApprovalKey {
    /// The approval's system note.
    Note(u64),
    /// No history: the `approved_at` of the current approval state.
    ApprovedAt(DateTime<Utc>),
}

impl fmt::Display for GitLabApprovalKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Note(id) => write!(f, "{id}"),
            Self::ApprovedAt(at) => f.write_str(&at.to_rfc3339_opts(SecondsFormat::Millis, true)),
        }
    }
}

/// Identity of a stored evidence item. Built only through the constructors below, so the
/// uid, kind and provider always agree.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", try_from = "RawItem")]
pub struct EvidenceItem {
    uid: EvidenceUid,
    kind: EvidenceKind,
    provider: Provider,
    external_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawItem {
    uid: EvidenceUid,
    kind: EvidenceKind,
    provider: Provider,
    external_id: String,
}

impl TryFrom<RawItem> for EvidenceItem {
    type Error = EvidenceError;

    fn try_from(raw: RawItem) -> Result<Self, Self::Error> {
        let tag = uid_tag(raw.kind, raw.provider);
        let prefix_ok = match raw.provider {
            Provider::LocalGit => raw.uid.0.starts_with(&format!("{tag}:")),
            Provider::GitHub => {
                raw.uid.0.starts_with(&format!("{tag}:"))
                    || (raw.kind == EvidenceKind::ReviewComment
                        && raw.uid.0.starts_with(&format!("{GITHUB_ISSUE_COMMENT}:")))
            }
            Provider::GitLab => {
                raw.uid.0.starts_with("gitlab:") && raw.uid.0.contains(&format!(":{tag}:"))
            }
            Provider::WindowsActivity => false,
        };
        if !raw.kind.is_stored() || !raw.kind.providers().contains(&raw.provider) || !prefix_ok {
            return Err(EvidenceError::KindMismatch { kind: raw.kind });
        }
        Ok(Self {
            uid: raw.uid,
            kind: raw.kind,
            provider: raw.provider,
            external_id: raw.external_id,
        })
    }
}

/// Uid prefix of a GitHub pull request's conversation comment. Issue comments and review
/// comments are numbered separately by GitHub, so they need different prefixes.
const GITHUB_ISSUE_COMMENT: &str = "github:issue_comment";

/// The `<provider>:<kind>` part of a uid (GitLab puts the instance in between).
fn uid_tag(kind: EvidenceKind, provider: Provider) -> &'static str {
    match (kind, provider) {
        (EvidenceKind::Commit, _) => "git:commit",
        (EvidenceKind::PullRequest, _) => "github:pull_request",
        (EvidenceKind::Review, _) => "github:review",
        (EvidenceKind::ReviewRequest, _) => "github:review_request",
        (EvidenceKind::ReviewComment, Provider::GitHub) => "github:review_comment",
        (EvidenceKind::ReviewComment, _) => "note",
        (EvidenceKind::MergeRequest, _) => "merge_request",
        (EvidenceKind::Approval, _) => "approval",
        (EvidenceKind::Unapproval, _) => "unapproval",
        (EvidenceKind::WindowActivity, _) => "activity",
    }
}

impl EvidenceItem {
    fn github(kind: EvidenceKind, id: u64) -> Self {
        Self {
            uid: EvidenceUid(format!("{}:{id}", uid_tag(kind, Provider::GitHub))),
            kind,
            provider: Provider::GitHub,
            external_id: id.to_string(),
        }
    }

    fn gitlab(kind: EvidenceKind, instance: &GitLabInstance, external_id: String) -> Self {
        Self {
            uid: EvidenceUid(format!(
                "gitlab:{}:{}:{external_id}",
                instance.key(),
                uid_tag(kind, Provider::GitLab)
            )),
            kind,
            provider: Provider::GitLab,
            external_id,
        }
    }

    /// `git:commit:<sha>`. One item per commit, whichever clone or request mentions it.
    #[must_use]
    pub fn commit(sha: &CommitSha) -> Self {
        Self {
            uid: EvidenceUid(format!("git:commit:{sha}")),
            kind: EvidenceKind::Commit,
            provider: Provider::LocalGit,
            external_id: sha.to_string(),
        }
    }

    /// `github:pull_request:<id>` (GitHub's global id, not the number).
    #[must_use]
    pub fn github_pull_request(id: u64) -> Self {
        Self::github(EvidenceKind::PullRequest, id)
    }

    /// `github:review:<id>`.
    #[must_use]
    pub fn github_review(id: u64) -> Self {
        Self::github(EvidenceKind::Review, id)
    }

    /// `github:review_comment:<id>`.
    #[must_use]
    pub fn github_review_comment(id: u64) -> Self {
        Self::github(EvidenceKind::ReviewComment, id)
    }

    /// `github:issue_comment:<id>`: a comment in a pull request's conversation (GitHub's
    /// issue comment), as opposed to a comment on its diff. Its kind is
    /// [`EvidenceKind::ReviewComment`]; GitHub numbers the two separately, hence the own
    /// prefix.
    #[must_use]
    pub fn github_issue_comment(id: u64) -> Self {
        Self {
            uid: EvidenceUid(format!("{GITHUB_ISSUE_COMMENT}:{id}")),
            kind: EvidenceKind::ReviewComment,
            provider: Provider::GitHub,
            external_id: id.to_string(),
        }
    }

    /// `github:review_request:<timeline event id>`.
    #[must_use]
    pub fn github_review_request(event_id: u64) -> Self {
        Self::github(EvidenceKind::ReviewRequest, event_id)
    }

    /// `gitlab:<instance>:merge_request:<id>` (global id, not the iid).
    #[must_use]
    pub fn gitlab_merge_request(instance: &GitLabInstance, id: u64) -> Self {
        Self::gitlab(EvidenceKind::MergeRequest, instance, id.to_string())
    }

    /// `gitlab:<instance>:note:<id>`: a non-system note (comment).
    #[must_use]
    pub fn gitlab_note(instance: &GitLabInstance, id: u64) -> Self {
        Self::gitlab(EvidenceKind::ReviewComment, instance, id.to_string())
    }

    /// `gitlab:<instance>:approval:<mr id>:<user id>:<note id | approved_at>`.
    #[must_use]
    pub fn gitlab_approval(
        instance: &GitLabInstance,
        merge_request_id: u64,
        user_id: u64,
        key: GitLabApprovalKey,
    ) -> Self {
        Self::gitlab(
            EvidenceKind::Approval,
            instance,
            format!("{merge_request_id}:{user_id}:{key}"),
        )
    }

    /// `gitlab:<instance>:unapproval:<mr id>:<user id>:<note id>`.
    #[must_use]
    pub fn gitlab_unapproval(
        instance: &GitLabInstance,
        merge_request_id: u64,
        user_id: u64,
        note_id: u64,
    ) -> Self {
        Self::gitlab(
            EvidenceKind::Unapproval,
            instance,
            format!("{merge_request_id}:{user_id}:{note_id}"),
        )
    }

    /// Stable uid.
    #[must_use]
    pub fn uid(&self) -> &EvidenceUid {
        &self.uid
    }

    /// Kind.
    #[must_use]
    pub fn kind(&self) -> EvidenceKind {
        self.kind
    }

    /// Provider.
    #[must_use]
    pub fn provider(&self) -> Provider {
        self.provider
    }

    /// The provider's own id (SHA for commits).
    #[must_use]
    pub fn external_id(&self) -> &str {
        &self.external_id
    }
}

/// Another person, recorded by login and/or provider user id **only**. There is no field
/// for their email or name.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", try_from = "RawOtherPerson")]
pub struct OtherPerson {
    login: Option<String>,
    user_id: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawOtherPerson {
    login: Option<String>,
    user_id: Option<u64>,
}

impl TryFrom<RawOtherPerson> for OtherPerson {
    type Error = EvidenceError;

    fn try_from(raw: RawOtherPerson) -> Result<Self, Self::Error> {
        Self::new(raw.login.as_deref(), raw.user_id)
    }
}

impl OtherPerson {
    /// Records another person.
    ///
    /// # Errors
    /// [`EvidenceError::InvalidLogin`] for a login that is empty, has whitespace or
    /// contains `@`.
    pub fn new(login: Option<&str>, user_id: Option<u64>) -> Result<Self, EvidenceError> {
        let login = login.map(validate_login).transpose()?.map(str::to_owned);
        Ok(Self { login, user_id })
    }

    /// Their login, when known.
    #[must_use]
    pub fn login(&self) -> Option<&str> {
        self.login.as_deref()
    }

    /// Their provider user id, when known.
    #[must_use]
    pub fn user_id(&self) -> Option<u64> {
        self.user_id
    }
}

/// Who did something.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "type")]
pub enum Actor {
    /// You.
    Me,
    /// Someone else.
    Other(OtherPerson),
}

impl Actor {
    /// Whether this is you.
    #[must_use]
    pub fn is_me(&self) -> bool {
        matches!(self, Self::Me)
    }
}

/// Someone asked to review. Deliberately has no conversion into a reviewer or a review:
/// being requested never counts as having reviewed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RequestedReviewer(pub Actor);

/// A link to the item on the provider's website: `https` only, no credentials.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct EvidenceUrl(String);

impl EvidenceUrl {
    /// Validates a web URL.
    ///
    /// # Errors
    /// [`EvidenceError::InvalidUrl`] unless it starts with `https://`, has a host, and has
    /// no credentials or whitespace.
    pub fn parse(url: &str) -> Result<Self, EvidenceError> {
        let url = url.trim();
        let rest = url
            .get(..8)
            .filter(|scheme| scheme.eq_ignore_ascii_case("https://"))
            .map(|_| &url[8..])
            .ok_or(EvidenceError::InvalidUrl {
                reason: "must be https",
            })?;
        let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
        if authority.is_empty() {
            return Err(EvidenceError::InvalidUrl {
                reason: "missing host",
            });
        }
        if authority.contains('@') {
            return Err(EvidenceError::InvalidUrl {
                reason: "must not contain credentials",
            });
        }
        if url.chars().any(char::is_whitespace) {
            return Err(EvidenceError::InvalidUrl {
                reason: "must not contain whitespace",
            });
        }
        Ok(Self(url.to_owned()))
    }

    /// The URL.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for EvidenceUrl {
    type Error = EvidenceError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

impl From<EvidenceUrl> for String {
    fn from(value: EvidenceUrl) -> Self {
        value.0
    }
}

/// One changed path of a commit, from `--numstat`. Line counts are `None` for binary
/// files. No diff or file content exists in the model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileChange {
    /// Path in the repository.
    pub path: String,
    /// Lines added, `None` for binary files.
    pub lines_added: Option<u32>,
    /// Lines removed, `None` for binary files.
    pub lines_removed: Option<u32>,
}

/// Raw facts about a commit, as read by the Git collector, before attribution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitFacts {
    /// Author email exactly as Git reports it.
    pub author_email: String,
    /// Author name exactly as Git reports it.
    pub author_name: String,
    /// Committer email exactly as Git reports it. Kept only when it is one of yours.
    pub committer_email: String,
    /// Committer name exactly as Git reports it. Kept only when the committer is you.
    pub committer_name: String,
    /// Parent hashes.
    pub parents: Vec<CommitSha>,
    /// Author time.
    pub authored_at: DateTime<Utc>,
    /// Committer time.
    pub committed_at: DateTime<Utc>,
    /// Subject line.
    pub subject: String,
    /// Message body, already passed through [`crate::RetentionSettings::admit_body`].
    pub body: Option<Body>,
    /// Changed paths with line counts.
    pub files: Vec<FileChange>,
}

impl EvidenceAttributes {
    /// The pull or merge request this item belongs to, for reviews, review requests,
    /// approvals and comments.
    #[must_use]
    pub fn change_request(&self) -> Option<&EvidenceUid> {
        match self {
            Self::ReviewRequest(a) => Some(&a.change_request),
            Self::Review(a) => Some(&a.change_request),
            Self::Approval(a) => Some(&a.change_request),
            Self::ReviewComment(a) => Some(&a.change_request),
            Self::Commit(_) | Self::ChangeRequest(_) => None,
        }
    }
}

/// Who committed a commit you authored. Another person's name or email is never kept
/// (ADR-0008): a committer who is not you is recorded only as [`Committer::Other`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "type")]
pub enum Committer {
    /// The committer email matches one of your enabled identities.
    Me {
        /// Committer name, as Git reports it (`None` when blank).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        /// Committer email (lowercase).
        email: Email,
    },
    /// Someone else committed it (for example a maintainer applying your patch).
    Other,
}

/// Attributes of a commit **you** authored. The two times stay separate instants and are
/// never turned into a duration. Which clones and refs it was seen on is sync data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitAttributes {
    author_email: Email,
    // Added after format version 1 was fixed: absent (and skipped) in revisions stored
    // before Stage 4, so their canonical form and content hash are unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    author_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    committer: Option<Committer>,
    parents: Vec<CommitSha>,
    authored_at: DateTime<Utc>,
    committed_at: DateTime<Utc>,
    subject: String,
    body: Option<Body>,
    files: Vec<FileChange>,
}

impl CommitAttributes {
    /// Builds the attributes of a commit whose author email matches one of your enabled
    /// identities. The committer is never considered.
    ///
    /// # Errors
    /// [`EvidenceError::NotSelfAuthored`] for anyone else's commit (it must not be stored).
    pub fn from_facts(identities: &IdentitySet, facts: CommitFacts) -> Result<Self, EvidenceError> {
        if identities.classify_author(&facts.author_email) != Authorship::SelfAuthored {
            return Err(EvidenceError::NotSelfAuthored);
        }
        let committer =
            if identities.classify_author(&facts.committer_email) == Authorship::SelfAuthored {
                Committer::Me {
                    name: non_blank(&facts.committer_name),
                    email: Email::parse(&facts.committer_email)?,
                }
            } else {
                Committer::Other
            };
        Ok(Self {
            author_email: Email::parse(&facts.author_email)?,
            author_name: non_blank(&facts.author_name),
            committer: Some(committer),
            parents: facts.parents,
            authored_at: facts.authored_at,
            committed_at: facts.committed_at,
            subject: facts.subject,
            body: facts.body,
            files: facts.files,
        })
    }

    /// Your author email.
    #[must_use]
    pub fn author_email(&self) -> &Email {
        &self.author_email
    }

    /// Your author name, when recorded.
    #[must_use]
    pub fn author_name(&self) -> Option<&str> {
        self.author_name.as_deref()
    }

    /// Who committed it, when recorded.
    #[must_use]
    pub fn committer(&self) -> Option<&Committer> {
        self.committer.as_ref()
    }

    /// Parent hashes.
    #[must_use]
    pub fn parents(&self) -> &[CommitSha] {
        &self.parents
    }

    /// Author time (the revision's occurrence time).
    #[must_use]
    pub fn authored_at(&self) -> DateTime<Utc> {
        self.authored_at
    }

    /// Committer time.
    #[must_use]
    pub fn committed_at(&self) -> DateTime<Utc> {
        self.committed_at
    }

    /// Subject line.
    #[must_use]
    pub fn subject(&self) -> &str {
        &self.subject
    }

    /// Message body, when admitted.
    #[must_use]
    pub fn body(&self) -> Option<&Body> {
        self.body.as_ref()
    }

    /// Changed paths.
    #[must_use]
    pub fn files(&self) -> &[FileChange] {
        &self.files
    }
}

fn non_blank(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

text_enum!(
    /// Lifecycle state of a pull or merge request.
    ChangeRequestState {
        /// Open.
        Open => "open",
        /// Closed without merging.
        Closed => "closed",
        /// Merged.
        Merged => "merged",
        /// Locked (GitLab).
        Locked => "locked",
    }
);

/// One commit listed by a pull or merge request: the hash and whether you authored it.
/// Never a commit item of its own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangeRequestCommit {
    /// Commit hash.
    pub sha: CommitSha,
    /// Yours or someone else's, by author email.
    pub authorship: Authorship,
}

/// A pull request (GitHub) or merge request (GitLab). The revision's repository is the
/// **target** repository; a request from a fork records the fork as `source_repository`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangeRequestAttributes {
    /// PR number or MR iid.
    pub number: u64,
    /// Title.
    pub title: String,
    /// Lifecycle state.
    pub state: ChangeRequestState,
    /// Draft.
    pub draft: bool,
    /// Created.
    pub created_at: DateTime<Utc>,
    /// Last updated.
    pub updated_at: DateTime<Utc>,
    /// Closed, if closed or merged.
    pub closed_at: Option<DateTime<Utc>>,
    /// Merged, if merged.
    pub merged_at: Option<DateTime<Utc>>,
    /// The fork the changes come from, when not the target repository.
    pub source_repository: Option<crate::RemoteRepositoryKey>,
    /// Source branch.
    pub source_branch: String,
    /// Target branch.
    pub target_branch: String,
    /// Reviewers currently requested (GitLab `reviewers`). Requested only; not reviews.
    pub requested_reviewers: Vec<RequestedReviewer>,
    /// Commits listed by the provider.
    pub commits: Vec<ChangeRequestCommit>,
    /// The provider's commit list was capped (GitHub returns at most 250).
    pub commits_truncated: bool,
    /// Description, when admitted.
    pub body: Option<Body>,
}

text_enum!(
    /// What happened to a review request.
    ReviewRequestAction {
        /// A review was requested.
        Requested => "requested",
        /// The request was removed.
        Removed => "removed",
    }
);

/// A review request (GitHub timeline `review_requested` / `review_request_removed`).
/// The revision's actor is whoever made the request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewRequestAttributes {
    /// The pull request.
    pub change_request: EvidenceUid,
    /// Who was asked.
    pub reviewer: RequestedReviewer,
    /// Requested or removed.
    pub action: ReviewRequestAction,
}

text_enum!(
    /// State of a submitted review. There is no pending state: a pending (draft) review
    /// is not evidence.
    SubmittedReviewState {
        /// Approved.
        Approved => "approved",
        /// Changes requested.
        ChangesRequested => "changes_requested",
        /// Commented.
        Commented => "commented",
        /// Dismissed after submission.
        Dismissed => "dismissed",
    }
);

/// A review that was actually submitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubmittedReview {
    state: SubmittedReviewState,
    submitted_at: DateTime<Utc>,
}

impl SubmittedReview {
    /// Interprets a GitHub review. `PENDING`, or a review without `submitted_at`, is
    /// not submitted and yields `Ok(None)`.
    ///
    /// # Errors
    /// [`EvidenceError::UnknownReviewState`] for a state the model does not know.
    pub fn from_github(
        state: &str,
        submitted_at: Option<DateTime<Utc>>,
    ) -> Result<Option<Self>, EvidenceError> {
        let state = match state {
            "PENDING" => return Ok(None),
            "APPROVED" => SubmittedReviewState::Approved,
            "CHANGES_REQUESTED" => SubmittedReviewState::ChangesRequested,
            "COMMENTED" => SubmittedReviewState::Commented,
            "DISMISSED" => SubmittedReviewState::Dismissed,
            _ => return Err(EvidenceError::UnknownReviewState),
        };
        Ok(submitted_at.map(|submitted_at| Self {
            state,
            submitted_at,
        }))
    }

    /// State.
    #[must_use]
    pub fn state(&self) -> SubmittedReviewState {
        self.state
    }

    /// Submission time (the revision's occurrence time).
    #[must_use]
    pub fn submitted_at(&self) -> DateTime<Utc> {
        self.submitted_at
    }
}

/// A submitted GitHub review. The revision's actor is the reviewer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewAttributes {
    /// The pull request.
    pub change_request: EvidenceUid,
    /// State and submission time.
    pub review: SubmittedReview,
    /// Review body, when admitted.
    pub body: Option<Body>,
}

/// Where a GitLab approval's time comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "type")]
pub enum ApprovalSource {
    /// An approval or unapproval system note, after its wording was checked against the
    /// instance.
    SystemNote {
        /// The note id.
        note_id: u64,
    },
    /// Only the current approval state (`approved_by[].approved_at`): history
    /// unavailable. Never used for unapprovals.
    CurrentState,
}

/// A GitLab approval or unapproval. The revision's actor is the approver.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalAttributes {
    /// The merge request.
    pub change_request: EvidenceUid,
    /// Where the time comes from.
    pub source: ApprovalSource,
}

/// A GitHub review comment or a GitLab non-system note. No `diff_hunk` or other code
/// exists in the model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewCommentAttributes {
    /// The pull or merge request.
    pub change_request: EvidenceUid,
    /// The review it belongs to (GitHub).
    pub review: Option<EvidenceUid>,
    /// The comment it replies to.
    pub in_reply_to: Option<EvidenceUid>,
    /// GitLab discussion (thread) id, for notes that belong to a discussion.
    pub discussion: Option<String>,
    /// File path, for comments on a diff.
    pub path: Option<String>,
    /// Line, for comments on a diff.
    pub line: Option<u32>,
    /// Last edited.
    pub updated_at: Option<DateTime<Utc>>,
    /// Comment body, when admitted.
    pub body: Option<Body>,
}

/// Kind-specific attributes of a revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "type")]
pub enum EvidenceAttributes {
    /// [`EvidenceKind::Commit`].
    Commit(CommitAttributes),
    /// [`EvidenceKind::PullRequest`] or [`EvidenceKind::MergeRequest`].
    ChangeRequest(ChangeRequestAttributes),
    /// [`EvidenceKind::ReviewRequest`].
    ReviewRequest(ReviewRequestAttributes),
    /// [`EvidenceKind::Review`].
    Review(ReviewAttributes),
    /// [`EvidenceKind::Approval`] or [`EvidenceKind::Unapproval`].
    Approval(ApprovalAttributes),
    /// [`EvidenceKind::ReviewComment`].
    ReviewComment(ReviewCommentAttributes),
}

impl EvidenceAttributes {
    fn matches_kind(&self, kind: EvidenceKind) -> bool {
        matches!(
            (self, kind),
            (Self::Commit(_), EvidenceKind::Commit)
                | (
                    Self::ChangeRequest(_),
                    EvidenceKind::PullRequest | EvidenceKind::MergeRequest
                )
                | (Self::ReviewRequest(_), EvidenceKind::ReviewRequest)
                | (Self::Review(_), EvidenceKind::Review)
                | (
                    Self::Approval(_),
                    EvidenceKind::Approval | EvidenceKind::Unapproval
                )
                | (Self::ReviewComment(_), EvidenceKind::ReviewComment)
        )
    }

    fn body(&self) -> Option<&Body> {
        match self {
            Self::Commit(a) => a.body.as_ref(),
            Self::ChangeRequest(a) => a.body.as_ref(),
            Self::Review(a) => a.body.as_ref(),
            Self::ReviewComment(a) => a.body.as_ref(),
            Self::ReviewRequest(_) | Self::Approval(_) => None,
        }
    }

    /// Highest class among the fields these attributes actually carry.
    fn privacy_class(&self) -> PrivacyClass {
        if self.body().is_some() {
            return PrivacyClass::Content;
        }
        let descriptive = match self {
            // Subject and title are always present.
            Self::Commit(_) | Self::ChangeRequest(_) | Self::ReviewRequest(_) => true,
            Self::ReviewComment(a) => a.path.is_some(),
            Self::Review(_) | Self::Approval(_) => false,
        };
        if descriptive {
            PrivacyClass::Descriptive
        } else {
            PrivacyClass::Identifier
        }
    }
}

/// Everything a source says about an item, before validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevisionDraft {
    /// When it happened: author time (commit), creation (request, comment), submission
    /// (review), request time (review request), approval time.
    pub occurred_at: DateTime<Utc>,
    /// Repository: required (remote) for provider items, absent for commits.
    pub repository: Option<RepositoryRef>,
    /// Link on the provider's website.
    pub url: Option<EvidenceUrl>,
    /// Who did it. Always [`Actor::Me`] for commits.
    pub actor: Actor,
    /// Kind-specific attributes.
    pub attributes: EvidenceAttributes,
}

/// SHA-256 of a revision's canonical JSON form, shown as lowercase hex.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ContentHash(String);

impl ContentHash {
    /// Lowercase hex digest.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ContentHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The exact data that is hashed, in a fixed field order.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Canonical<'a> {
    format_version: u16,
    item: &'a EvidenceItem,
    occurred_at: &'a DateTime<Utc>,
    repository: &'a Option<RepositoryRef>,
    url: &'a Option<EvidenceUrl>,
    actor: &'a Actor,
    attributes: &'a EvidenceAttributes,
}

/// An immutable revision of a stored evidence item.
///
/// Invariants, checked by [`EvidenceRevision::new`] and on deserialisation:
/// - the attributes belong to the item's kind;
/// - a body is present only when the actor is you;
/// - a commit's actor is you and it carries no repository;
/// - every provider item carries a remote repository;
/// - a review occurs at its submission time;
/// - an unapproval comes from a system note;
/// - the content hash matches the content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", try_from = "StoredRevision")]
pub struct EvidenceRevision {
    format_version: u16,
    item: EvidenceItem,
    occurred_at: DateTime<Utc>,
    repository: Option<RepositoryRef>,
    url: Option<EvidenceUrl>,
    actor: Actor,
    attributes: EvidenceAttributes,
    content_hash: ContentHash,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredRevision {
    format_version: u16,
    item: EvidenceItem,
    occurred_at: DateTime<Utc>,
    repository: Option<RepositoryRef>,
    url: Option<EvidenceUrl>,
    actor: Actor,
    attributes: EvidenceAttributes,
    content_hash: ContentHash,
}

impl TryFrom<StoredRevision> for EvidenceRevision {
    type Error = EvidenceError;

    fn try_from(stored: StoredRevision) -> Result<Self, Self::Error> {
        if stored.format_version != REVISION_FORMAT_VERSION {
            return Err(EvidenceError::UnsupportedFormat {
                found: stored.format_version,
            });
        }
        let revision = Self::new(
            stored.item,
            RevisionDraft {
                occurred_at: stored.occurred_at,
                repository: stored.repository,
                url: stored.url,
                actor: stored.actor,
                attributes: stored.attributes,
            },
        )?;
        if revision.content_hash != stored.content_hash {
            return Err(EvidenceError::HashMismatch);
        }
        Ok(revision)
    }
}

impl EvidenceRevision {
    /// Validates a draft and computes its content hash.
    ///
    /// # Errors
    /// The [`EvidenceError`] naming the first violated invariant (see the type docs).
    pub fn new(item: EvidenceItem, draft: RevisionDraft) -> Result<Self, EvidenceError> {
        let kind = item.kind;
        let RevisionDraft {
            occurred_at,
            repository,
            url,
            actor,
            attributes,
        } = draft;
        if !attributes.matches_kind(kind) {
            return Err(EvidenceError::KindMismatch { kind });
        }
        if attributes.body().is_some() && actor != Actor::Me {
            return Err(EvidenceError::BodyNotAllowed { kind });
        }
        match kind {
            EvidenceKind::Commit => {
                if actor != Actor::Me {
                    return Err(EvidenceError::ActorNotAllowed { kind });
                }
                if repository.is_some() {
                    return Err(EvidenceError::RepositoryNotAllowed { kind });
                }
            }
            _ => {
                if !matches!(repository, Some(RepositoryRef::Remote(_))) {
                    return Err(EvidenceError::RemoteRepositoryRequired { kind });
                }
            }
        }
        match &attributes {
            EvidenceAttributes::Review(review) if review.review.submitted_at != occurred_at => {
                return Err(EvidenceError::ReviewTimeMismatch);
            }
            EvidenceAttributes::Approval(approval)
                if kind == EvidenceKind::Unapproval
                    && !matches!(approval.source, ApprovalSource::SystemNote { .. }) =>
            {
                return Err(EvidenceError::UnapprovalWithoutNote);
            }
            _ => {}
        }
        let content_hash = hash(&Canonical {
            format_version: REVISION_FORMAT_VERSION,
            item: &item,
            occurred_at: &occurred_at,
            repository: &repository,
            url: &url,
            actor: &actor,
            attributes: &attributes,
        });
        Ok(Self {
            format_version: REVISION_FORMAT_VERSION,
            item,
            occurred_at,
            repository,
            url,
            actor,
            attributes,
            content_hash,
        })
    }

    /// The item this revision describes.
    #[must_use]
    pub fn item(&self) -> &EvidenceItem {
        &self.item
    }

    /// Canonical format version.
    #[must_use]
    pub fn format_version(&self) -> u16 {
        self.format_version
    }

    /// When it happened.
    #[must_use]
    pub fn occurred_at(&self) -> DateTime<Utc> {
        self.occurred_at
    }

    /// Repository, if any.
    #[must_use]
    pub fn repository(&self) -> Option<&RepositoryRef> {
        self.repository.as_ref()
    }

    /// Link on the provider's website.
    #[must_use]
    pub fn url(&self) -> Option<&EvidenceUrl> {
        self.url.as_ref()
    }

    /// Who did it.
    #[must_use]
    pub fn actor(&self) -> &Actor {
        &self.actor
    }

    /// Kind-specific attributes.
    #[must_use]
    pub fn attributes(&self) -> &EvidenceAttributes {
        &self.attributes
    }

    /// Content hash.
    #[must_use]
    pub fn content_hash(&self) -> &ContentHash {
        &self.content_hash
    }

    /// The highest privacy class among the fields this revision actually carries.
    #[must_use]
    pub fn privacy_class(&self) -> PrivacyClass {
        let common = if self.url.is_some()
            || self.repository.is_some()
            || matches!(self.actor, Actor::Other(_))
        {
            PrivacyClass::Descriptive
        } else {
            PrivacyClass::Identifier
        };
        common.max(self.attributes.privacy_class())
    }
}

fn hash(canonical: &Canonical<'_>) -> ContentHash {
    // Serialising plain structs, enums, strings, numbers and vectors cannot fail.
    let bytes = serde_json::to_vec(canonical).expect("canonical revision is always serialisable");
    let digest = Sha256::digest(&bytes);
    let mut hex = String::with_capacity(64);
    for byte in digest.iter() {
        let _ = write!(hex, "{byte:02x}");
    }
    ContentHash(hex)
}
