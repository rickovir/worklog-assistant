//! Read-only MCP server for Worklog Assistant (ADR-0021).
//!
//! Stage 11.2 is the library behind the server, without any MCP SDK:
//! - [`config`]: the command-line flags, what is exposed ([`Exposure`]) and where the
//!   database is.
//! - [`source`]: one read-only open and one read snapshot per call, built into the export
//!   document by `worklog_exporter::document_from_store`, as the desktop export does.
//! - [`query`]: pure functions from that document to the tool responses in [`views`],
//!   with privacy stripping, review states, grouping, warnings and size limits.
//!
//! Nothing here writes to the database or starts tracking.
#![forbid(unsafe_code)]

pub mod config;
pub mod query;
pub mod source;
pub mod views;

pub use config::{Command, Config, ConfigError, Exposure, default_db_path, parse_args};
pub use query::{
    Detail, ExposedDocument, GroupBy, QueryError, RESPONSE_BUDGET_BYTES, TIMELINE_PAGE_ITEMS,
    expose, get_day, get_entries, list_days, parse_date, parse_range, status,
};
pub use source::{DatabaseState, Source, SourceError};

/// Version of this server (the workspace version, shared with the app).
pub const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");
