//! Jira Cloud connector for Worklog Assistant (ADR-0022).
//!
//! Reads, from the Jira Cloud REST API v3 and for the one site you name: who the token
//! belongs to, whether time tracking is on, your tickets (key, summary, type, status and
//! parent), and which worklogs a ticket has. Ticket descriptions, comments and assignees
//! are never requested. It writes one thing: worklogs, which it adds and removes.
//!
//! - [`JiraSite`], [`CloudId`], [`AccountEmail`], [`JiraEndpoint`]: checked connection
//!   details. Tokens with scopes go to `api.atlassian.com`, tokens without to the site.
//! - [`JiraApi`]: one account, rate limits and retries. Sends `GET`s only.
//! - [`find_cloud_id`], [`check_account`], [`time_tracking_enabled`], [`check_access`]:
//!   connection set-up.
//! - [`list_tickets`], [`find_ticket`]: tickets, kept in memory by the caller only.
//!
//! - [`post_worklog`], [`remove_worklog`]: add or remove one worklog, through a
//!   `WriteClient` the caller passes in. They tell "nothing happened" from "nobody knows"
//!   ([`WriteError`]) and never send twice after an unclear outcome.
//! - [`find_worklog`], [`has_worklog`], [`own_worklogs`]: what a ticket already has.
//!
//! Only `worklogs` uses the writing client of `worklog-http`; a test checks it. Tokens come
//! from the Credential Manager and are never stored, logged or returned.
#![forbid(unsafe_code)]

mod api;
mod connect;
mod error;
mod site;
mod tickets;
mod wire;
mod worklogs;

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
pub use worklogs::{
    NewWorklog, OwnWorklog, Removal, WriteError, find_worklog, has_worklog, own_worklogs,
    post_worklog, remove_worklog,
};
