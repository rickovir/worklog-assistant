//! Conversions between domain values and SQLite column values.

use chrono::{DateTime, Utc};
use worklog_core::StoreError;

/// UTC timestamp to milliseconds since the Unix epoch.
pub(crate) fn to_millis(at: DateTime<Utc>) -> i64 {
    at.timestamp_millis()
}

/// Milliseconds since the Unix epoch to a UTC timestamp.
pub(crate) fn from_millis(ms: i64) -> rusqlite::Result<DateTime<Utc>> {
    DateTime::from_timestamp_millis(ms)
        .ok_or_else(|| invalid(format!("timestamp {ms} out of range")))
}

/// Parses a stored text enum.
pub(crate) fn parse_text<T>(text: &str) -> rusqlite::Result<T>
where
    T: std::str::FromStr,
    T::Err: std::fmt::Display,
{
    text.parse().map_err(|err: T::Err| invalid(err.to_string()))
}

/// A process id stored as INTEGER back to `u32`.
pub(crate) fn to_pid(value: Option<i64>) -> rusqlite::Result<Option<u32>> {
    value
        .map(|v| u32::try_from(v).map_err(|_| invalid(format!("pid {v} out of range"))))
        .transpose()
}

fn invalid(message: String) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        0,
        rusqlite::types::Type::Integer,
        Box::new(StoreError::InvalidData(message)),
    )
}
