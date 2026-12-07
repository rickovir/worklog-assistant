//! The one timestamp format of the export: RFC 3339, UTC, exactly three fractional
//! digits, `Z` suffix (`2026-12-07T02:00:00.000Z`).

use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
use serde::{Deserialize, Deserializer, Serializer};

/// Formats `at` in the export format. Sub-millisecond precision is dropped.
#[must_use]
pub fn format(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Drops sub-millisecond precision, so a value survives a write/read round trip.
#[must_use]
pub fn truncate_to_millis(at: DateTime<Utc>) -> DateTime<Utc> {
    let nanos = i64::from(at.timestamp_subsec_nanos() % 1_000_000);
    at - TimeDelta::nanoseconds(nanos)
}

pub(crate) fn serialize<S: Serializer>(
    at: &DateTime<Utc>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&format(*at))
}

pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<DateTime<Utc>, D::Error> {
    let text = String::deserialize(deserializer)?;
    DateTime::parse_from_rfc3339(&text)
        .map(|at| at.with_timezone(&Utc))
        .map_err(serde::de::Error::custom)
}

/// The same format for optional timestamps (`null` when absent).
pub(crate) mod option {
    use chrono::{DateTime, Utc};
    use serde::{Deserialize, Deserializer, Serializer};

    #[expect(clippy::ref_option, reason = "signature required by serde's `with`")]
    pub(crate) fn serialize<S: Serializer>(
        at: &Option<DateTime<Utc>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match at {
            Some(at) => super::serialize(at, serializer),
            None => serializer.serialize_none(),
        }
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<DateTime<Utc>>, D::Error> {
        Option::<String>::deserialize(deserializer)?
            .map(|text| {
                DateTime::parse_from_rfc3339(&text)
                    .map(|at| at.with_timezone(&Utc))
                    .map_err(serde::de::Error::custom)
            })
            .transpose()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn always_three_fraction_digits_and_z() {
        let whole: DateTime<Utc> = "2026-12-07T02:00:00Z".parse().unwrap();
        assert_eq!(format(whole), "2026-12-07T02:00:00.000Z");
        let nanos: DateTime<Utc> = "2026-12-07T02:00:00.123456789Z".parse().unwrap();
        assert_eq!(format(nanos), "2026-12-07T02:00:00.123Z");
        assert_eq!(
            truncate_to_millis(nanos),
            "2026-12-07T02:00:00.123Z".parse::<DateTime<Utc>>().unwrap()
        );
    }
}
