//! The parts of GitHub's JSON the connector reads. Everything else, including
//! `diff_hunk`, patches and file contents, is skipped while parsing and never held.
//! Bodies are read as text only so the retention rules can decide; they are dropped
//! unless admitted (your own, with body storage on).

use chrono::{DateTime, Utc};
use serde::Deserialize;

/// A user (`null` for deleted accounts, which GitHub shows as "ghost").
#[derive(Debug, Clone, Deserialize)]
pub struct User {
    /// Numeric id.
    pub id: u64,
    /// Login.
    pub login: String,
}

/// `GET /repos/{owner}/{repo}`.
#[derive(Debug, Deserialize)]
pub struct Repository {
    /// Numeric id.
    pub id: u64,
    /// `owner/name` as GitHub has it now (follows renames and transfers).
    pub full_name: String,
    /// Web address.
    pub html_url: String,
    /// Fork parent, as reported by GitHub.
    #[serde(default)]
    pub parent: Option<RepositoryLink>,
}

/// A repository reference inside another object.
#[derive(Debug, Clone, Deserialize)]
pub struct RepositoryLink {
    /// Web address.
    pub html_url: String,
}

/// An entry of `GET /user/repos`.
#[derive(Debug, Deserialize)]
pub struct ListedRepository {
    /// Web address.
    pub html_url: String,
    /// Private.
    #[serde(default)]
    pub private: bool,
    /// A fork.
    #[serde(default)]
    pub fork: bool,
}

/// One side of a pull request.
#[derive(Debug, Deserialize)]
pub struct Branch {
    /// Branch name.
    #[serde(rename = "ref")]
    pub name: String,
    /// The repository; `null` when a fork was deleted.
    #[serde(default)]
    pub repo: Option<RepositoryLink>,
}

/// An entry of `GET /repos/{owner}/{repo}/pulls`.
#[derive(Debug, Deserialize)]
pub struct PullRequest {
    /// Global id (the uid uses it).
    pub id: u64,
    /// Number in the repository.
    pub number: u64,
    /// Web address.
    pub html_url: String,
    /// `open` or `closed`.
    pub state: String,
    /// Title.
    pub title: String,
    /// Author.
    #[serde(default)]
    pub user: Option<User>,
    /// Description; kept only when admitted.
    #[serde(default)]
    pub body: Option<String>,
    /// Created.
    pub created_at: DateTime<Utc>,
    /// Last updated (comments and reviews update it too).
    pub updated_at: DateTime<Utc>,
    /// Closed.
    #[serde(default)]
    pub closed_at: Option<DateTime<Utc>>,
    /// Merged.
    #[serde(default)]
    pub merged_at: Option<DateTime<Utc>>,
    /// Draft.
    #[serde(default)]
    pub draft: Option<bool>,
    /// Source.
    pub head: Branch,
    /// Target.
    pub base: Branch,
    /// Users currently requested (teams are not people and are left out).
    #[serde(default)]
    pub requested_reviewers: Vec<User>,
}

/// An entry of `GET …/pulls/{n}/reviews`.
#[derive(Debug, Deserialize)]
pub struct Review {
    /// Id.
    pub id: u64,
    /// Reviewer.
    #[serde(default)]
    pub user: Option<User>,
    /// `APPROVED`, `CHANGES_REQUESTED`, `COMMENTED`, `DISMISSED` or `PENDING`.
    pub state: String,
    /// Absent for pending reviews.
    #[serde(default)]
    pub submitted_at: Option<DateTime<Utc>>,
    /// Body; kept only when admitted.
    #[serde(default)]
    pub body: Option<String>,
    /// Web address.
    #[serde(default)]
    pub html_url: Option<String>,
}

/// An entry of `GET …/pulls/{n}/comments` (a comment on the diff). Its `diff_hunk` is
/// not read.
#[derive(Debug, Deserialize)]
pub struct ReviewComment {
    /// Id.
    pub id: u64,
    /// The review it belongs to.
    #[serde(default)]
    pub pull_request_review_id: Option<u64>,
    /// The comment it answers.
    #[serde(default)]
    pub in_reply_to_id: Option<u64>,
    /// Author.
    #[serde(default)]
    pub user: Option<User>,
    /// File path.
    #[serde(default)]
    pub path: Option<String>,
    /// Line in the current diff.
    #[serde(default)]
    pub line: Option<u32>,
    /// Line in the diff it was written on.
    #[serde(default)]
    pub original_line: Option<u32>,
    /// Created.
    pub created_at: DateTime<Utc>,
    /// Last edited.
    pub updated_at: DateTime<Utc>,
    /// Body; kept only when admitted.
    #[serde(default)]
    pub body: Option<String>,
    /// Web address.
    #[serde(default)]
    pub html_url: Option<String>,
}

/// An entry of `GET …/issues/{n}/comments` (the pull request's conversation).
#[derive(Debug, Deserialize)]
pub struct IssueComment {
    /// Id.
    pub id: u64,
    /// Author.
    #[serde(default)]
    pub user: Option<User>,
    /// Created.
    pub created_at: DateTime<Utc>,
    /// Last edited.
    pub updated_at: DateTime<Utc>,
    /// Body; kept only when admitted.
    #[serde(default)]
    pub body: Option<String>,
    /// Web address.
    #[serde(default)]
    pub html_url: Option<String>,
}

/// An entry of `GET …/issues/{n}/timeline`. Only `review_requested` and
/// `review_request_removed` are used; other event shapes parse to mostly empty values.
#[derive(Debug, Deserialize)]
pub struct TimelineEvent {
    /// Event name.
    #[serde(default)]
    pub event: Option<String>,
    /// Event id.
    #[serde(default)]
    pub id: Option<u64>,
    /// Who did it.
    #[serde(default)]
    pub actor: Option<User>,
    /// The user asked (absent when a team was asked).
    #[serde(default)]
    pub requested_reviewer: Option<User>,
    /// When.
    #[serde(default)]
    pub created_at: Option<DateTime<Utc>>,
}

/// A commit's author, read only to tell whether the commit is yours. The address is
/// compared and dropped, never stored.
#[derive(Debug, Deserialize)]
pub struct CommitPerson {
    /// Address.
    #[serde(default)]
    pub email: Option<String>,
}

/// The `commit` object of a listed commit.
#[derive(Debug, Deserialize)]
pub struct CommitInfo {
    /// Author.
    #[serde(default)]
    pub author: Option<CommitPerson>,
}

/// An entry of `GET …/pulls/{n}/commits`.
#[derive(Debug, Deserialize)]
pub struct PullRequestCommit {
    /// Hash.
    pub sha: String,
    /// Git data.
    pub commit: CommitInfo,
}
