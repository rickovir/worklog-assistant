//! GitLab JSON → evidence revisions (ADR-0008, ADR-0016).
//!
//! - The actor is `Me` only when GitLab's user id is your account id; anyone else is
//!   recorded by username and id only.
//! - A body is kept only through [`RetentionSettings::admit_body`]: off by default and
//!   never for someone else. System-note text is never kept.
//! - Requested reviewers are recorded on the merge request as *requested*; being a
//!   reviewer is never a review.
//! - Every item points at the merge request's **target** project.

use chrono::{DateTime, Utc};
use worklog_evidence::{
    Actor, ApprovalAttributes, ApprovalSource, ChangeRequestAttributes, ChangeRequestCommit,
    ChangeRequestState, CommitSha, EvidenceAttributes, EvidenceError, EvidenceItem,
    EvidenceRevision, EvidenceUid, EvidenceUrl, GitLabApprovalKey, GitLabInstance, IdentitySet,
    OtherPerson, ProviderAccount, RemoteRepositoryKey, RepositoryRef, RequestedReviewer,
    RetentionSettings, ReviewCommentAttributes, RevisionDraft,
};

use crate::wire;

/// What decides whose an item is and what content is kept.
#[derive(Debug, Clone, Copy)]
pub struct Context<'a> {
    /// The instance.
    pub instance: &'a GitLabInstance,
    /// Your account on it.
    pub account: &'a ProviderAccount,
    /// Body retention.
    pub retention: RetentionSettings,
    /// Your commit email identities.
    pub identities: &'a IdentitySet,
}

impl Context<'_> {
    /// The actor for a GitLab user; a deleted account is someone else with no username.
    ///
    /// # Errors
    /// [`EvidenceError::InvalidLogin`] for a malformed username.
    pub fn actor(&self, user: Option<&wire::User>) -> Result<Actor, EvidenceError> {
        match user {
            Some(user) => self.account.actor(user.id, Some(&user.username)),
            None => Ok(Actor::Other(OtherPerson::new(None, None)?)),
        }
    }

    fn body(&self, actor: &Actor, text: Option<&str>) -> Option<worklog_evidence::Body> {
        text.and_then(|text| self.retention.admit_body(actor, text))
    }
}

/// The repository key of a project's web address on this instance.
///
/// # Errors
/// [`EvidenceError::InvalidRemoteUrl`] for an address on another host.
pub fn project_key(
    instance: &GitLabInstance,
    web_url: &str,
) -> Result<RemoteRepositoryKey, EvidenceError> {
    let key = RemoteRepositoryKey::from_remote_url(web_url)?;
    if key.authority() != instance.key() {
        return Err(EvidenceError::InvalidRemoteUrl {
            reason: "not on this GitLab instance",
        });
    }
    Ok(key)
}

fn url(text: Option<&str>) -> Option<EvidenceUrl> {
    text.and_then(|u| EvidenceUrl::parse(u).ok())
}

/// The merge request's lifecycle state; `None` for one the model does not know.
#[must_use]
pub fn state(text: &str) -> Option<ChangeRequestState> {
    Some(match text {
        "opened" => ChangeRequestState::Open,
        "closed" => ChangeRequestState::Closed,
        "merged" => ChangeRequestState::Merged,
        "locked" => ChangeRequestState::Locked,
        _ => return None,
    })
}

/// Why a merge request was left out.
#[derive(Debug)]
pub enum Skip {
    /// GitLab's data breaks a model rule.
    Model(EvidenceError),
    /// A state this version of the app does not know.
    UnknownState,
}

impl From<EvidenceError> for Skip {
    fn from(err: EvidenceError) -> Self {
        Self::Model(err)
    }
}

/// A merge request, with the commits GitLab lists for it.
///
/// # Errors
/// [`Skip`] when GitLab's data breaks a model rule or has an unknown state.
pub fn merge_request(
    ctx: &Context<'_>,
    mr: &wire::MergeRequest,
    target: &RemoteRepositoryKey,
    source: Option<RemoteRepositoryKey>,
    commits: &[wire::Commit],
    commits_truncated: bool,
) -> Result<EvidenceRevision, Skip> {
    let actor = ctx.actor(mr.author.as_ref())?;
    let requested_reviewers = mr
        .reviewers
        .iter()
        .flatten()
        .map(|user| ctx.actor(Some(user)).map(RequestedReviewer))
        .collect::<Result<Vec<_>, _>>()?;
    let commits = commits
        .iter()
        .filter_map(|c| {
            Some(ChangeRequestCommit {
                sha: CommitSha::parse(&c.id).ok()?,
                authorship: ctx
                    .identities
                    .classify_author(c.author_email.as_deref().unwrap_or_default()),
            })
        })
        .collect();
    let body = ctx.body(&actor, mr.description.as_deref());
    EvidenceRevision::new(
        EvidenceItem::gitlab_merge_request(ctx.instance, mr.id),
        RevisionDraft {
            occurred_at: mr.created_at,
            repository: Some(RepositoryRef::Remote(target.clone())),
            url: url(Some(&mr.web_url)),
            actor,
            attributes: EvidenceAttributes::ChangeRequest(ChangeRequestAttributes {
                number: mr.iid,
                title: mr.title.clone(),
                state: state(&mr.state).ok_or(Skip::UnknownState)?,
                draft: mr.draft.or(mr.work_in_progress).unwrap_or(false),
                created_at: mr.created_at,
                updated_at: mr.updated_at,
                closed_at: mr.closed_at,
                merged_at: mr.merged_at,
                source_repository: source.filter(|s| s != target),
                source_branch: mr.source_branch.clone(),
                target_branch: mr.target_branch.clone(),
                requested_reviewers,
                commits,
                commits_truncated,
                body,
            }),
        },
    )
    .map_err(Skip::Model)
}

/// The merge request an item belongs to and where it lives.
#[derive(Debug, Clone)]
pub struct Parent {
    /// GitLab's global merge request id.
    pub id: u64,
    /// The merge request's uid.
    pub change_request: EvidenceUid,
    /// Its target project.
    pub repository: RemoteRepositoryKey,
    /// Its web address, for note links.
    pub web_url: String,
}

/// A comment (non-system note). `first` is the discussion's first note when this note
/// replies to it.
///
/// # Errors
/// [`EvidenceError`] when GitLab's data breaks a model rule.
pub fn note(
    ctx: &Context<'_>,
    parent: &Parent,
    discussion: &wire::Discussion,
    note: &wire::Note,
) -> Result<EvidenceRevision, EvidenceError> {
    let actor = ctx.actor(note.author.as_ref())?;
    let body = ctx.body(&actor, note.body.as_deref());
    let first = discussion.notes.first().filter(|first| first.id != note.id);
    let position = note.position.as_ref();
    EvidenceRevision::new(
        EvidenceItem::gitlab_note(ctx.instance, note.id),
        RevisionDraft {
            occurred_at: note.created_at,
            repository: Some(RepositoryRef::Remote(parent.repository.clone())),
            url: url(Some(&format!("{}#note_{}", parent.web_url, note.id))),
            actor,
            attributes: EvidenceAttributes::ReviewComment(ReviewCommentAttributes {
                change_request: parent.change_request.clone(),
                review: None,
                in_reply_to: first.map(|first| {
                    EvidenceItem::gitlab_note(ctx.instance, first.id)
                        .uid()
                        .clone()
                }),
                discussion: (!discussion.individual_note).then(|| discussion.id.clone()),
                path: position
                    .and_then(|p| p.new_path.clone().or_else(|| p.old_path.clone()))
                    .filter(|p| !p.trim().is_empty()),
                line: position.and_then(|p| p.new_line.or(p.old_line)),
                updated_at: note.updated_at.filter(|u| *u > note.created_at),
                body,
            }),
        },
    )
}

/// What a system note says, for the two kinds the connector recognises.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemNote {
    /// "approved this merge request".
    Approved,
    /// "unapproved this merge request".
    Unapproved,
}

/// Recognises GitLab's approval wording. The text is compared, never stored.
#[must_use]
pub fn system_note(note: &wire::Note) -> Option<SystemNote> {
    if !note.system {
        return None;
    }
    let text = note
        .body
        .as_deref()?
        .trim()
        .trim_end_matches('.')
        .to_lowercase();
    match text.as_str() {
        "approved this merge request" => Some(SystemNote::Approved),
        "unapproved this merge request" => Some(SystemNote::Unapproved),
        _ => None,
    }
}

/// An approval at `at`, keyed by its note or by `approved_at`.
///
/// # Errors
/// [`EvidenceError`] for a malformed username.
pub fn approval(
    ctx: &Context<'_>,
    parent: &Parent,
    approver: &wire::User,
    key: GitLabApprovalKey,
    at: DateTime<Utc>,
) -> Result<EvidenceRevision, EvidenceError> {
    let source = match key {
        GitLabApprovalKey::Note(note_id) => ApprovalSource::SystemNote { note_id },
        GitLabApprovalKey::ApprovedAt(_) => ApprovalSource::CurrentState,
    };
    EvidenceRevision::new(
        EvidenceItem::gitlab_approval(ctx.instance, parent.id, approver.id, key),
        RevisionDraft {
            occurred_at: at,
            repository: Some(RepositoryRef::Remote(parent.repository.clone())),
            url: url(Some(&parent.web_url)),
            actor: ctx.actor(Some(approver))?,
            attributes: EvidenceAttributes::Approval(ApprovalAttributes {
                change_request: parent.change_request.clone(),
                source,
            }),
        },
    )
}

/// An unapproval, from its system note.
///
/// # Errors
/// [`EvidenceError`] for a malformed username.
pub fn unapproval(
    ctx: &Context<'_>,
    parent: &Parent,
    approver: &wire::User,
    note: &wire::Note,
) -> Result<EvidenceRevision, EvidenceError> {
    EvidenceRevision::new(
        EvidenceItem::gitlab_unapproval(ctx.instance, parent.id, approver.id, note.id),
        RevisionDraft {
            occurred_at: note.created_at,
            repository: Some(RepositoryRef::Remote(parent.repository.clone())),
            url: url(Some(&parent.web_url)),
            actor: ctx.actor(Some(approver))?,
            attributes: EvidenceAttributes::Approval(ApprovalAttributes {
                change_request: parent.change_request.clone(),
                source: ApprovalSource::SystemNote { note_id: note.id },
            }),
        },
    )
}
