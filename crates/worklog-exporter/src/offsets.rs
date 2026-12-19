//! The UTC offset of each approved entry, beside the document (Stage 13.3).
//!
//! The export contract gives offsets per day, in the zone of the moment of export. A Jira
//! worklog needs the offset of the **entry**: the zone you were in when you decided, which
//! may differ from the current one. The file format has no field for it and stays as it
//! is; callers that need it get this map from the same snapshot
//! ([`crate::document_with_offsets_from_store`]).

use std::collections::BTreeMap;

use chrono::{DateTime, FixedOffset, Offset, TimeZone, Utc};
use worklog_core::local_day_bounds;
use worklog_correlation::{Allocation, AllocationStatus};

/// The UTC offset at the start of each approved entry, by [`crate::v1::Entry::id`].
pub type EntryOffsets = BTreeMap<i64, FixedOffset>;

/// The offset in effect when each approved allocation starts.
///
/// An allocation stores its zone's name and the offset at the **start of its day**. When
/// `tz` is that zone (`zone_name` is the stored name and the day's offset agrees), the
/// offset at the entry's start is taken from `tz`, so it is right after a
/// daylight-saving change too. Otherwise the stored offset is used as it is.
///
/// An allocation without any time has no start and is left out.
#[must_use]
pub fn entry_offsets<Tz: TimeZone>(
    allocations: &[Allocation],
    tz: &Tz,
    zone_name: Option<&str>,
) -> EntryOffsets {
    allocations
        .iter()
        .filter(|a| a.status == AllocationStatus::Approved)
        .filter_map(|a| Some((a.id.0, entry_offset(a, tz, zone_name)?)))
        .collect()
}

fn entry_offset<Tz: TimeZone>(
    allocation: &Allocation,
    tz: &Tz,
    zone_name: Option<&str>,
) -> Option<FixedOffset> {
    let start = allocation
        .slices
        .iter()
        .map(|s| s.start)
        .chain(allocation.unobserved.map(|u| u.start))
        .min()?;
    let stored = FixedOffset::east_opt(allocation.utc_offset_minutes.checked_mul(60)?)?;
    let offset_at = |at: DateTime<Utc>| tz.offset_from_utc_datetime(&at.naive_utc()).fix();
    let same_zone = zone_name == Some(allocation.time_zone.as_str())
        && local_day_bounds(allocation.local_date, tz)
            .is_ok_and(|day| offset_at(day.start) == stored);
    Some(if same_zone { offset_at(start) } else { stored })
}
