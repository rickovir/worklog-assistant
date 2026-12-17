//! GitHub connector for Worklog Assistant (ADR-0009, ADR-0015).
//!
//! Collects, from the GitHub REST API and for the repositories you choose: pull requests,
//! who wrote them, **your** submitted reviews, **your** review and conversation comments,
//! and review requests that ask you or that you made. Being asked to review is a review
//! request, never a review.
//!
//! - [`GitHubApi`]: one token, `GET` only, rate limits, retries, pagination.
//! - [`check_token`], [`visible_repositories`], [`check_access`]: connection set-up.
//! - [`sync_github`]: manual, incremental sync into evidence storage.
//!
//! Metadata only by default: no source code, diffs, patches or file contents are
//! requested; bodies are kept only for your own items and only with body storage on;
//! other people are recorded by login and id, never by email. Tokens come from the
//! Credential Manager and are never stored, logged or returned. No `gh` CLI or other
//! tool's credentials are used.
#![forbid(unsafe_code)]

mod api;
mod connect;
mod convert;
mod error;
mod sync;
mod wire;

pub use api::{API_BASE, API_VERSION, GitHubApi, Listing, Page, SystemWaiter};
pub use connect::{
    EndpointCheck, TokenCheck, TokenKind, VisibleRepository, check_access, check_token,
    visible_repositories,
};
pub use convert::MAX_PULL_REQUEST_COMMITS;
pub use error::{GitHubError, describe_permissions};
pub use sync::{GitHubSyncReport, RepositoryReport, SyncOptions, sync_github};
pub use worklog_http::{WaitPolicy, Waiter};
