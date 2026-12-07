//! The exported date range and its day windows.

use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use worklog_core::{DayWindow, local_day_bounds};

use crate::error::ExportError;

/// Maximum number of local dates in one export.
pub const MAX_RANGE_DAYS: u32 = 31;

/// An inclusive range of local calendar dates, at most [`MAX_RANGE_DAYS`] long.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DateRange {
    start: NaiveDate,
    end: NaiveDate,
}

impl DateRange {
    /// A validated range.
    ///
    /// # Errors
    ///
    /// [`ExportError::InvalidRange`] if `end` is before `start`,
    /// [`ExportError::RangeTooLong`] if it covers more than [`MAX_RANGE_DAYS`] dates.
    pub fn new(start: NaiveDate, end: NaiveDate) -> Result<Self, ExportError> {
        if end < start {
            return Err(ExportError::InvalidRange { start, end });
        }
        let days = (end - start).num_days() + 1;
        if days > i64::from(MAX_RANGE_DAYS) {
            return Err(ExportError::RangeTooLong { days });
        }
        Ok(Self { start, end })
    }

    /// A single date.
    #[must_use]
    pub const fn single(date: NaiveDate) -> Self {
        Self {
            start: date,
            end: date,
        }
    }

    /// First date.
    #[must_use]
    pub const fn start(&self) -> NaiveDate {
        self.start
    }

    /// Last date (inclusive).
    #[must_use]
    pub const fn end(&self) -> NaiveDate {
        self.end
    }

    /// The dates of the range in order.
    pub fn dates(&self) -> impl Iterator<Item = NaiveDate> + use<> {
        let end = self.end;
        self.start.iter_days().take_while(move |d| *d <= end)
    }

    /// Resolves every date to its UTC window in `tz`. Computed once per export and used
    /// both for the database read and for building the document.
    ///
    /// # Errors
    ///
    /// [`ExportError::Report`] for dates at the edge of chrono's range.
    pub fn resolve<Tz: TimeZone>(&self, tz: &Tz) -> Result<ExportDays, ExportError> {
        let windows = self
            .dates()
            .map(|date| local_day_bounds(date, tz))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(ExportDays {
            range: *self,
            windows,
        })
    }
}

/// A [`DateRange`] resolved to consecutive UTC day windows (never empty).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportDays {
    range: DateRange,
    windows: Vec<DayWindow>,
}

impl ExportDays {
    /// The dates.
    #[must_use]
    pub const fn range(&self) -> DateRange {
        self.range
    }

    /// One window per date, in order.
    #[must_use]
    pub fn windows(&self) -> &[DayWindow] {
        &self.windows
    }

    /// Start of the first day (UTC).
    #[must_use]
    pub fn start(&self) -> DateTime<Utc> {
        self.windows
            .first()
            .expect("a DateRange covers at least one day")
            .start
    }

    /// End of the last day (UTC, exclusive).
    #[must_use]
    pub fn end(&self) -> DateTime<Utc> {
        self.windows
            .last()
            .expect("a DateRange covers at least one day")
            .end
    }
}

#[cfg(test)]
mod tests {
    use chrono::FixedOffset;

    use super::*;

    fn date(s: &str) -> NaiveDate {
        s.parse().unwrap()
    }

    #[test]
    fn ranges_are_inclusive_and_limited_to_31_days() {
        let one = DateRange::new(date("2026-12-07"), date("2026-12-07")).unwrap();
        assert_eq!(one.dates().count(), 1);
        let full = DateRange::new(date("2026-12-01"), date("2026-12-31")).unwrap();
        assert_eq!(full.dates().count(), 31);
        assert!(matches!(
            DateRange::new(date("2026-12-01"), date("2027-01-01")),
            Err(ExportError::RangeTooLong { days: 32 })
        ));
        assert!(matches!(
            DateRange::new(date("2026-12-07"), date("2026-12-06")),
            Err(ExportError::InvalidRange { .. })
        ));
    }

    #[test]
    fn resolved_days_are_consecutive_windows() {
        let tz = FixedOffset::east_opt(7 * 3600).unwrap();
        let days = DateRange::new(date("2026-12-06"), date("2026-12-08"))
            .unwrap()
            .resolve(&tz)
            .unwrap();
        let windows = days.windows();
        assert_eq!(windows.len(), 3);
        assert!(windows.windows(2).all(|w| w[0].end == w[1].start));
        assert_eq!(
            days.start(),
            "2026-12-05T17:00:00Z".parse::<DateTime<Utc>>().unwrap()
        );
        assert_eq!(
            days.end(),
            "2026-12-08T17:00:00Z".parse::<DateTime<Utc>>().unwrap()
        );
    }
}
