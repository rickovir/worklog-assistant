//! GitLab Self-Managed connector for Worklog Assistant (ADR-0009, ADR-0016).
//!
//! Collects, from the GitLab REST API (v4) of an instance you name and for the projects
//! you choose: merge requests, who wrote them, who was asked to review them, **your**
//! comments, and **your** approvals and unapprovals. Being a requested reviewer is
//! recorded as a request on the merge request, never as a review.
//!
//! - [`GitLabApi`]: one instance and token, `GET` only, rate limits, retries, pagination.
//! - [`check_token`], [`visible_projects`], [`check_access`]: connection set-up.
//! - [`sync_gitlab`]: manual, incremental sync into evidence storage.
//!
//! Metadata only by default: no source code, diffs, patches or file contents are
//! requested; bodies are kept only for your own items and only with body storage on;
//! other people are recorded by username and id, never by email. Tokens come from the
//! Credential Manager and are never stored, logged or returned. No `glab` CLI or other
//! tool's credentials are used.
#![forbid(unsafe_code)]

mod api;
mod connect;
mod convert;
mod error;
mod sync;
mod wire;

pub use api::{GitLabApi, Listing, Page, encode_path, project_id_path, project_path};
pub use connect::{
    EndpointCheck, REQUIRED_SCOPE, TokenCheck, VisibleProject, check_access, check_token,
    visible_projects,
};
pub use error::GitLabError;
pub use sync::{GitLabSyncReport, ProjectReport, SyncOptions, sync_gitlab};
pub use worklog_http::{SystemWaiter, WaitPolicy, Waiter};
