//! Jira worklog drafts from your approved entries (ADR-0022, Stage 13.3).
//!
//! Pure: no I/O, no clock, no process, no network. Three steps:
//!
//! 1. [`DraftSource::new`] takes the export document, each entry's UTC offset
//!    (`worklog_exporter::document_with_offsets_from_store`) and your tickets.
//! 2. [`DraftSource::claude_input`] gives the exact JSON for Claude.
//! 3. [`Draft::from_plan`] checks Claude's answer and gives one row per ticket per day;
//!    [`Draft::without_claude`] does the same from known ticket keys alone, and
//!    [`Draft::assign`] puts entries on the ticket you choose.
//!
//! Claude's answer is untrusted input. It names entry ids, tickets and comments; every
//! date, start and duration comes from the entries themselves.
#![forbid(unsafe_code)]

mod input;
mod plan;
mod text;

pub use input::{
    ClaudeInput, DevelopmentTitles, DraftSource, InputError, MAX_INPUT_BYTES, MAX_TICKETS, Ticket,
    TicketParent,
};
pub use plan::{
    AssignError, Confidence, DayTotals, Draft, DraftRow, DraftWarning, Plan, PlanError, PlanLine,
    PlanUnmatched, Unmatched, UnmatchedReason, parse_plan, plan_schema,
};
pub use text::{MAX_COMMENT_CHARS, clean_comment};
