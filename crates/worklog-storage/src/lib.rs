//! SQLite persistence for Worklog Assistant.
//!
//! Every process (desktop app, future MCP server) opens its own [`SqliteStore`]
//! connections. Cross-process safety comes from SQLite itself: WAL journal mode,
//! `busy_timeout`, `BEGIN IMMEDIATE` write transactions, short transactions, bounded
//! retries on `SQLITE_BUSY`, and a partial unique index that allows only one active
//! tracking session across all processes. See `docs/adr/0003-sqlite-concurrency.md`.
#![forbid(unsafe_code)]

mod connection;
mod convert;
mod migrations;
mod reporting;
mod store;

pub use connection::{OpenMode, StoreOptions};
pub use migrations::SCHEMA_VERSION;
pub use store::SqliteStore;
