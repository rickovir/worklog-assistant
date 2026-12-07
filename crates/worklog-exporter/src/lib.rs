//! Versioned JSON export of recorded activity (ADR-0007).
//!
//! The crate has no knowledge of SQLite or Tauri. Callers resolve a [`DateRange`] to day
//! windows, load one read snapshot of the records (privacy already applied by
//! `worklog-storage`), call [`build_export`], and write the result with
//! [`write_export`]. The file format is defined by the [`v1`] module.
#![forbid(unsafe_code)]

mod build;
mod error;
mod range;
pub mod timestamp;
pub mod v1;
mod write;

pub use build::{ExportOptions, build_export};
pub use error::ExportError;
pub use range::{DateRange, ExportDays, MAX_RANGE_DAYS};
pub use write::{to_json, write_export};
