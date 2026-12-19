//! Jira Cloud connector for Worklog Assistant (ADR-0022).
//!
//! Reads, from the Jira Cloud REST API v3 and for the one site you name: who the token
//! belongs to, whether time tracking is on, and your tickets (key, summary, type, status
//! and parent). Ticket descriptions, comments, assignees and other people are never
//! requested.
//!
//! - [`JiraSite`], [`CloudId`], [`AccountEmail`], [`JiraEndpoint`]: checked connection
//!   details. Tokens with scopes go to `api.atlassian.com`, tokens without to the site.
//! - [`JiraApi`]: one account, `GET` only, rate limits and retries.
//! - [`find_cloud_id`], [`check_account`], [`time_tracking_enabled`], [`check_access`]:
//!   connection set-up.
//! - [`list_tickets`], [`find_ticket`]: tickets, kept in memory by the caller only.
//!
//! Nothing here can change Jira: the crate does not use the writing client of
//! `worklog-http`. Tokens come from the Credential Manager and are never stored, logged or
//! returned.
#![forbid(unsafe_code)]

mod api;
mod connect;
mod error;
mod site;
mod tickets;
mod wire;

pub use api::JiraApi;
pub use connect::{
    AccessReport, EndpointCheck, JiraAccount, check_access, check_account, find_cloud_id,
    time_tracking_enabled,
};
pub use error::JiraError;
pub use site::{AccountEmail, CloudId, GATEWAY, JiraEndpoint, JiraSite, TokenKind};
pub use tickets::{
    DEFAULT_QUERY, MAX_TICKETS, Ticket, TicketList, TicketParent, check_query, find_ticket,
    list_tickets,
};
pub use worklog_http::{SystemWaiter, WaitPolicy, Waiter};
