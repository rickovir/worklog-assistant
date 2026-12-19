//! Versioned JSON export of recorded activity (ADR-0007).
//!
//! The crate has no knowledge of SQLite or Tauri. Callers resolve a [`DateRange`] to day
//! windows, load one read snapshot of the records (privacy already applied by
//! `worklog-storage`), call [`build_export`], and write the result with
//! [`write_export`]. The file format is defined by the [`v1`] module.
//!
//! [`document_from_store`] does all of it from one read snapshot of `worklog-storage`;
//! [`document_with_offsets_from_store`] also returns each entry's UTC offset, which the
//! file format does not carry.
//!
//! [`build_export_with_entries`] also adds your approved entries (schema 1.1,
//! ADR-0019) from an [`EntryInput`]; [`build_export_with_activity`] also adds your
//! development activity (schema 1.2, Stage 12) from an [`ActivityInput`].
#![forbid(unsafe_code)]

mod activity;
mod build;
mod entries;
mod error;
mod offsets;
mod range;
mod snapshot;
mod ticket;
pub mod timestamp;
pub mod v1;
mod write;

pub use activity::{
    ActivityEventInput, ActivityInput, RepositoryInput, SHORT_SHA_LEN, build_export_with_activity,
};
pub use build::{ExportOptions, build_export};
pub use entries::{EntryInput, ProjectInfo, build_export_with_entries};
pub use error::ExportError;
pub use offsets::{EntryOffsets, entry_offsets};
pub use range::{DateRange, ExportDays, MAX_RANGE_DAYS};
pub use snapshot::{
    Contents, activity_input, document_from_store, document_with_offsets_from_store, entry_input,
};
pub use ticket::ticket_keys;
pub use write::{to_json, write_export};
