//! GitHub JSON → evidence revisions (ADR-0008, ADR-0015).
//!
//! - The actor is `Me` only when GitHub's user id is your account id; anyone else is
//!   recorded by login and id only.
//! - A body is kept only through [`RetentionSettings::admit_body`]: off by default and
//!   never for someone else.
//! - A pending review is not a review; a team review request is not a person.
//! - Every item points at the pull request's **target** repository, so project mapping
//!   resolves it through the existing repository links.

use worklog_evidence::{
    Actor, ChangeRequestAttributes, ChangeRequestCommit, ChangeRequestState, CommitSha,
    EvidenceAttributes, EvidenceError, EvidenceItem, EvidenceRevision, EvidenceUid, EvidenceUrl,
    IdentitySet, OtherPerson, ProviderAccount, RemoteRepositoryKey, RepositoryRef,
    RequestedReviewer, RetentionSettings, ReviewAttributes, ReviewCommentAttributes,
    ReviewRequestAction, ReviewRequestAttributes, RevisionDraft, SubmittedReview,
};

use crate::wire;

/// GitHub returns at most this many commits for a pull request.
pub const MAX_PULL_REQUEST_COMMITS: usize = 250;

/// What decides whose an item is and what content is kept.
#[derive(Debug, Clone, Copy)]
pub struct Context<'a> {
    /// Your GitHub account.
    pub account: &'a ProviderAccount,
    /// Body retention.
    pub retention: RetentionSettings,
    /// Your commit email identities (with your GitHub no-reply addresses).
    pub identities: &'a IdentitySet,
}

impl Context<'_> {
    /// The actor for a GitHub user; a deleted account is someone else with no login.
    ///
    /// # Errors
    /// [`EvidenceError::InvalidLogin`] for a malformed login.
    pub fn actor(&self, user: Option<&wire::User>) -> Result<Actor, EvidenceError> {
        match user {
            Some(user) => self.account.actor(user.id, Some(&user.login)),
            None => Ok(Actor::Other(OtherPerson::new(None, None)?)),
        }
    }

    fn body(&self, actor: &Actor, text: Option<&str>) -> Option<worklog_evidence::Body> {
        text.and_then(|text| self.retention.admit_body(actor, text))
    }
}

/// The repository key of a GitHub web address (`https://github.com/owner/name`).
///
/// # Errors
/// [`EvidenceError::InvalidRemoteUrl`] for anything else.
pub fn repository_key(html_url: &str) -> Result<RemoteRepositoryKey, EvidenceError> {
    let key = RemoteRepositoryKey::from_remote_url(html_url)?;
    if key.authority() != "github.com" {
        return Err(EvidenceError::InvalidRemoteUrl {
            reason: "not a github.com repository",
        });
    }
    Ok(key)
}

fn url(html_url: Option<&str>) -> Option<EvidenceUrl> {
    html_url.and_then(|u| EvidenceUrl::parse(u).ok())
}

/// A pull request, with the commits GitHub lists for it.
///
/// # Errors
/// [`EvidenceError`] when GitHub's data breaks a model rule.
pub fn pull_request(
    ctx: &Context<'_>,
    pr: &wire::PullRequest,
    commits: &[wire::PullRequestCommit],
) -> Result<EvidenceRevision, EvidenceError> {
    let target = pr
        .base
        .repo
        .as_ref()
        .ok_or(EvidenceError::InvalidRemoteUrl {
            reason: "pull request without a target repository",
        })?;
    let target_key = repository_key(&target.html_url)?;
    let source_repository = match &pr.head.repo {
        Some(head) => {
            let key = repository_key(&head.html_url)?;
            (key != target_key).then_some(key)
        }
        None => None,
    };
    let actor = ctx.actor(pr.user.as_ref())?;
    let state = if pr.merged_at.is_some() {
        ChangeRequestState::Merged
    } else if pr.state == "open" {
        ChangeRequestState::Open
    } else {
        ChangeRequestState::Closed
    };
    let requested_reviewers = pr
        .requested_reviewers
        .iter()
        .map(|user| ctx.actor(Some(user)).map(RequestedReviewer))
        .collect::<Result<Vec<_>, _>>()?;
    let commits: Vec<ChangeRequestCommit> = commits
        .iter()
        .filter_map(|c| {
            let sha = CommitSha::parse(&c.sha).ok()?;
            let email = c
                .commit
                .author
                .as_ref()
                .and_then(|a| a.email.as_deref())
                .unwrap_or_default();
            Some(ChangeRequestCommit {
                sha,
                authorship: ctx.identities.classify_author(email),
            })
        })
        .collect();
    let body = ctx.body(&actor, pr.body.as_deref());
    EvidenceRevision::new(
        EvidenceItem::github_pull_request(pr.id),
        RevisionDraft {
            occurred_at: pr.created_at,
            repository: Some(RepositoryRef::Remote(target_key)),
            url: url(Some(&pr.html_url)),
            actor,
            attributes: EvidenceAttributes::ChangeRequest(ChangeRequestAttributes {
                number: pr.number,
                title: pr.title.clone(),
                state,
                draft: pr.draft.unwrap_or(false),
                created_at: pr.created_at,
                updated_at: pr.updated_at,
                closed_at: pr.closed_at,
                merged_at: pr.merged_at,
                source_repository,
                source_branch: pr.head.name.clone(),
                target_branch: pr.base.name.clone(),
                requested_reviewers,
                commits_truncated: commits.len() >= MAX_PULL_REQUEST_COMMITS,
                commits,
                body,
            }),
        },
    )
}

/// The pull request an item belongs to and where it lives.
#[derive(Debug, Clone)]
pub struct Parent {
    /// The pull request's uid.
    pub change_request: EvidenceUid,
    /// Its target repository.
    pub repository: RemoteRepositoryKey,
}

/// A submitted review; `None` for a pending one.
///
/// # Errors
/// [`EvidenceError`] for an unknown state or a malformed login.
pub fn review(
    ctx: &Context<'_>,
    parent: &Parent,
    review: &wire::Review,
) -> Result<Option<EvidenceRevision>, EvidenceError> {
    let Some(submitted) = SubmittedReview::from_github(&review.state, review.submitted_at)? else {
        return Ok(None);
    };
    let actor = ctx.actor(review.user.as_ref())?;
    let body = ctx.body(&actor, review.body.as_deref());
    EvidenceRevision::new(
        EvidenceItem::github_review(review.id),
        RevisionDraft {
            occurred_at: submitted.submitted_at(),
            repository: Some(RepositoryRef::Remote(parent.repository.clone())),
            url: url(review.html_url.as_deref()),
            actor,
            attributes: EvidenceAttributes::Review(ReviewAttributes {
                change_request: parent.change_request.clone(),
                review: submitted,
                body,
            }),
        },
    )
    .map(Some)
}

fn edited(
    created: chrono::DateTime<chrono::Utc>,
    updated: chrono::DateTime<chrono::Utc>,
) -> Option<chrono::DateTime<chrono::Utc>> {
    (updated > created).then_some(updated)
}

/// A comment on the pull request's diff.
///
/// # Errors
/// [`EvidenceError`] when GitHub's data breaks a model rule.
pub fn review_comment(
    ctx: &Context<'_>,
    parent: &Parent,
    comment: &wire::ReviewComment,
) -> Result<EvidenceRevision, EvidenceError> {
    let actor = ctx.actor(comment.user.as_ref())?;
    let body = ctx.body(&actor, comment.body.as_deref());
    EvidenceRevision::new(
        EvidenceItem::github_review_comment(comment.id),
        RevisionDraft {
            occurred_at: comment.created_at,
            repository: Some(RepositoryRef::Remote(parent.repository.clone())),
            url: url(comment.html_url.as_deref()),
            actor,
            attributes: EvidenceAttributes::ReviewComment(ReviewCommentAttributes {
                change_request: parent.change_request.clone(),
                review: comment
                    .pull_request_review_id
                    .map(|id| EvidenceItem::github_review(id).uid().clone()),
                in_reply_to: comment
                    .in_reply_to_id
                    .map(|id| EvidenceItem::github_review_comment(id).uid().clone()),
                discussion: None,
                path: comment.path.clone().filter(|p| !p.trim().is_empty()),
                line: comment.line.or(comment.original_line),
                updated_at: edited(comment.created_at, comment.updated_at),
                body,
            }),
        },
    )
}

/// A comment in the pull request's conversation.
///
/// # Errors
/// [`EvidenceError`] when GitHub's data breaks a model rule.
pub fn issue_comment(
    ctx: &Context<'_>,
    parent: &Parent,
    comment: &wire::IssueComment,
) -> Result<EvidenceRevision, EvidenceError> {
    let actor = ctx.actor(comment.user.as_ref())?;
    let body = ctx.body(&actor, comment.body.as_deref());
    EvidenceRevision::new(
        EvidenceItem::github_issue_comment(comment.id),
        RevisionDraft {
            occurred_at: comment.created_at,
            repository: Some(RepositoryRef::Remote(parent.repository.clone())),
            url: url(comment.html_url.as_deref()),
            actor,
            attributes: EvidenceAttributes::ReviewComment(ReviewCommentAttributes {
                change_request: parent.change_request.clone(),
                review: None,
                in_reply_to: None,
                discussion: None,
                path: None,
                line: None,
                updated_at: edited(comment.created_at, comment.updated_at),
                body,
            }),
        },
    )
}

/// A review being requested or withdrawn; `None` for other timeline events and for
/// requests to a team.
///
/// # Errors
/// [`EvidenceError`] for a malformed login.
pub fn review_request(
    ctx: &Context<'_>,
    parent: &Parent,
    event: &wire::TimelineEvent,
) -> Result<Option<EvidenceRevision>, EvidenceError> {
    let action = match event.event.as_deref() {
        Some("review_requested") => ReviewRequestAction::Requested,
        Some("review_request_removed") => ReviewRequestAction::Removed,
        _ => return Ok(None),
    };
    let (Some(id), Some(reviewer), Some(created_at)) = (
        event.id,
        event.requested_reviewer.as_ref(),
        event.created_at,
    ) else {
        return Ok(None);
    };
    let reviewer = RequestedReviewer(ctx.actor(Some(reviewer))?);
    EvidenceRevision::new(
        EvidenceItem::github_review_request(id),
        RevisionDraft {
            occurred_at: created_at,
            repository: Some(RepositoryRef::Remote(parent.repository.clone())),
            url: None,
            actor: ctx.actor(event.actor.as_ref())?,
            attributes: EvidenceAttributes::ReviewRequest(ReviewRequestAttributes {
                change_request: parent.change_request.clone(),
                reviewer,
                action,
            }),
        },
    )
    .map(Some)
}

/// Whether a review request involves you: you were asked, or you asked.
#[must_use]
pub fn request_involves_me(revision: &EvidenceRevision) -> bool {
    match revision.attributes() {
        EvidenceAttributes::ReviewRequest(request) => {
            request.reviewer.0.is_me() || revision.actor().is_me()
        }
        _ => false,
    }
}
