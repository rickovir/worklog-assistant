//! Jira worklog drafts from your approved entries (ADR-0022).
//!
//! 1. [`DraftSource::new`] takes the export document, each entry's UTC offset
//!    (`worklog_exporter::document_with_offsets_from_store`) and your tickets.
//! 2. [`DraftSource::claude_input`] gives the exact JSON for Claude.
//! 3. [`Claude::locate`] finds the installed Claude Code, and [`ClaudeRuns::draft`] runs it
//!    once with your own login and returns a [`Plan`].
//! 4. [`Draft::from_plan`] checks the plan and gives one row per ticket per day;
//!    [`Draft::without_claude`] does the same from known ticket keys alone, and
//!    [`Draft::assign`] puts entries on the ticket you choose.
//!
//! Claude's answer is untrusted input. It names entry ids, tickets and comments; every
//! date, start and duration comes from the entries themselves.
//!
//! Only `claude` and `process` touch the outside, and only to run `claude.exe`. The rest is
//! pure: no I/O, no clock, no process, no network.
#![deny(unsafe_code)]

mod claude;
mod input;
mod plan;
mod process;
mod text;

pub use claude::{Claude, ClaudeError, ClaudeLogin, ClaudeModel, ClaudePath, ClaudeRuns, NoDraft};
pub use input::{
    ClaudeInput, DevelopmentTitles, DraftSource, InputError, MAX_INPUT_BYTES, MAX_TICKETS, Ticket,
    TicketParent,
};
pub use plan::{
    AssignError, Confidence, DayTotals, Draft, DraftRow, DraftWarning, Plan, PlanError, PlanLine,
    PlanUnmatched, Unmatched, UnmatchedReason, parse_plan, plan_schema,
};
pub use text::{MAX_COMMENT_CHARS, clean_comment};
