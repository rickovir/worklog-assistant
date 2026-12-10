//! Privacy classes and content retention (ADR-0008).
//!
//! Every field of every stored evidence kind has a declared [`PrivacyClass`] (see
//! [`crate::EvidenceKind::field_classes`]). Free-text bodies are the only `content` and can
//! only be created through [`RetentionSettings::admit_body`]: off by default, and only for
//! your own items.

use std::num::NonZeroU32;

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

use crate::evidence::Actor;

text_enum!(
    /// How sensitive a field is. Ordered: `identifier < descriptive < content`.
    PrivacyClass {
        /// Ids, numbers, states, timestamps, counts.
        Identifier => "identifier",
        /// Titles, subjects, branch names, file paths, logins, URLs.
        Descriptive => "descriptive",
        /// Free-text bodies written by a person.
        Content => "content",
    }
);

/// The declared class of one field of an evidence kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FieldClass {
    /// Field name, as serialised.
    pub field: &'static str,
    /// Its class.
    pub class: PrivacyClass,
}

/// A free-text body (commit message body, description, review or comment body) that
/// passed the retention rules. It cannot be constructed any other way, except by reading
/// back a revision that is itself re-validated.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Body(String);

impl Body {
    /// The text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Body {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        if value.trim().is_empty() {
            Err("blank body")
        } else {
            Ok(Self(value))
        }
    }
}

impl From<Body> for String {
    fn from(value: Body) -> Self {
        value.0
    }
}

/// What evidence content is kept, and for how long.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RetentionSettings {
    /// Keep bodies of **your own** items. Off by default; subjects and titles are kept
    /// either way.
    pub store_own_bodies: bool,
    /// Delete evidence older than this many days. `None` (default) keeps everything.
    pub max_age_days: Option<NonZeroU32>,
}

impl RetentionSettings {
    /// Admits a body only when body storage is on, `author` is you, and the text is not
    /// blank. Other people's text is never kept.
    #[must_use]
    pub fn admit_body(&self, author: &Actor, text: &str) -> Option<Body> {
        if !self.store_own_bodies || *author != Actor::Me || text.trim().is_empty() {
            return None;
        }
        Some(Body(text.to_owned()))
    }

    /// Whether evidence that occurred at `occurred_at` is past the retention age at
    /// `now`. Always `false` when no age is set.
    #[must_use]
    pub fn is_expired(&self, occurred_at: DateTime<Utc>, now: DateTime<Utc>) -> bool {
        self.max_age_days
            .is_some_and(|days| now - occurred_at > Duration::days(i64::from(days.get())))
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;
    use crate::evidence::OtherPerson;

    #[test]
    fn classes_are_ordered_by_sensitivity() {
        assert!(PrivacyClass::Identifier < PrivacyClass::Descriptive);
        assert!(PrivacyClass::Descriptive < PrivacyClass::Content);
        for class in PrivacyClass::ALL {
            assert_eq!(class.as_str().parse::<PrivacyClass>(), Ok(*class));
        }
    }

    #[test]
    fn bodies_are_off_by_default() {
        let settings = RetentionSettings::default();
        assert!(!settings.store_own_bodies);
        assert_eq!(settings.max_age_days, None);
        assert_eq!(settings.admit_body(&Actor::Me, "text"), None);
    }

    #[test]
    fn only_my_non_blank_bodies_are_admitted() {
        let on = RetentionSettings {
            store_own_bodies: true,
            max_age_days: None,
        };
        assert_eq!(
            on.admit_body(&Actor::Me, "fixed it").unwrap().as_str(),
            "fixed it"
        );
        assert_eq!(on.admit_body(&Actor::Me, "  \n"), None);
        let other = Actor::Other(OtherPerson::new(Some("colleague"), Some(5)).unwrap());
        assert_eq!(on.admit_body(&other, "their words"), None);
    }

    #[test]
    fn retention_age_expires_only_when_set() {
        let now = Utc.with_ymd_and_hms(2026, 12, 8, 0, 0, 0).unwrap();
        let old = now - Duration::days(31);
        assert!(!RetentionSettings::default().is_expired(old, now));
        let thirty = RetentionSettings {
            store_own_bodies: false,
            max_age_days: NonZeroU32::new(30),
        };
        assert!(thirty.is_expired(old, now));
        assert!(!thirty.is_expired(now - Duration::days(30), now));
    }

    #[test]
    fn a_blank_body_cannot_be_deserialised() {
        assert!(serde_json::from_str::<Body>("\"  \"").is_err());
        assert!(serde_json::from_str::<Body>("\"ok\"").is_ok());
    }
}
