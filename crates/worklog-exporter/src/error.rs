//! Export failures.

use std::path::PathBuf;

use chrono::NaiveDate;
use thiserror::Error;
use worklog_core::ReportError;

use crate::range::MAX_RANGE_DAYS;

/// Why an export could not be produced or written.
#[derive(Debug, Error)]
pub enum ExportError {
    /// The end date is before the start date.
    #[error("the end date {end} is before the start date {start}")]
    InvalidRange {
        /// First date.
        start: NaiveDate,
        /// Last date.
        end: NaiveDate,
    },
    /// More than [`MAX_RANGE_DAYS`] dates.
    #[error("the range covers {days} days; at most {MAX_RANGE_DAYS} are allowed")]
    RangeTooLong {
        /// Requested number of dates.
        days: i64,
    },
    /// A date could not be mapped to a UTC window.
    #[error(transparent)]
    Report(#[from] ReportError),
    /// The document could not be serialized.
    #[error("could not serialize the export: {0}")]
    Serialize(#[from] serde_json::Error),
    /// The file could not be written.
    #[error("could not write {}: {source}", path.display())]
    Io {
        /// Destination file.
        path: PathBuf,
        /// Underlying error.
        #[source]
        source: std::io::Error,
    },
}
