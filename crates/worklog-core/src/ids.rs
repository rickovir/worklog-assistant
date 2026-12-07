//! Typed row identifiers so a session id can never be passed where an activity id is expected.

use serde::{Deserialize, Serialize};

macro_rules! id_type {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub i64);

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                self.0.fmt(f)
            }
        }
    };
}

id_type!(
    /// Row id of a `tracking_sessions` row.
    SessionId
);
id_type!(
    /// Row id of an `activities` row.
    ActivityId
);
id_type!(
    /// Row id of an `idle_periods` row.
    IdlePeriodId
);
id_type!(
    /// Row id of a `privacy_rules` row.
    PrivacyRuleId
);
