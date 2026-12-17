//! Window activity as evidence (ADR-0008): built when read from a recorded activity, after
//! the **current** privacy policy is applied, and never stored or copied.

use chrono::{DateTime, Utc};
use worklog_core::{Activity, ActivityDetails, PrivacyPolicy, TitleState};

use crate::evidence::{EvidenceKind, EvidenceUid, Provider};
use crate::privacy::PrivacyClass;

/// A recorded foreground-window activity viewed as evidence.
///
/// The only constructor applies [`PrivacyPolicy::filter_stored`] itself, so it cannot
/// show anything the policy hides, including after a rule is added later. It has a span
/// rather than one instant, and no content hash because it is never stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowActivityEvidence {
    uid: EvidenceUid,
    activity: Activity,
}

impl WindowActivityEvidence {
    /// Applies the current privacy policy to a stored activity and wraps it.
    #[must_use]
    pub fn from_stored(policy: &PrivacyPolicy, activity: Activity) -> Self {
        let activity = policy.filter_stored(activity);
        Self {
            uid: EvidenceUid::window_activity(activity.id),
            activity,
        }
    }

    /// `activity:<row id>`.
    #[must_use]
    pub fn uid(&self) -> &EvidenceUid {
        &self.uid
    }

    /// Always [`EvidenceKind::WindowActivity`].
    #[must_use]
    pub fn kind(&self) -> EvidenceKind {
        EvidenceKind::WindowActivity
    }

    /// Always [`Provider::WindowsActivity`].
    #[must_use]
    pub fn provider(&self) -> Provider {
        Provider::WindowsActivity
    }

    /// The activity's row id.
    #[must_use]
    pub fn activity_id(&self) -> worklog_core::ActivityId {
        self.activity.id
    }

    /// The filtered activity.
    #[must_use]
    pub fn into_activity(self) -> Activity {
        self.activity
    }

    /// Start of the span.
    #[must_use]
    pub fn started_at(&self) -> DateTime<Utc> {
        self.activity.started_at
    }

    /// End of the span.
    #[must_use]
    pub fn ended_at(&self) -> DateTime<Utc> {
        self.activity.ended_at
    }

    /// The filtered details: no identity when excluded, no title unless `full`.
    #[must_use]
    pub fn details(&self) -> &ActivityDetails {
        &self.activity.details
    }

    /// `identifier` once an exclude rule removed the app's identity, otherwise
    /// `descriptive` (process name, path, and title when kept).
    #[must_use]
    pub fn privacy_class(&self) -> PrivacyClass {
        if self.activity.details.title_state == TitleState::Excluded {
            PrivacyClass::Identifier
        } else {
            PrivacyClass::Descriptive
        }
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;
    use worklog_core::{
        ActivityId, MatchKind, PrivacyAction, PrivacyRule, SessionId, TitleCaptureMode,
    };

    use super::*;

    fn activity(process: &str, title: &str) -> Activity {
        Activity {
            id: ActivityId(12),
            session_id: SessionId(1),
            started_at: Utc.with_ymd_and_hms(2026, 12, 8, 9, 0, 0).unwrap(),
            ended_at: Utc.with_ymd_and_hms(2026, 12, 8, 9, 5, 0).unwrap(),
            details: ActivityDetails {
                pid: Some(4),
                process_name: Some(process.to_owned()),
                executable_path: Some(format!("C:\\Apps\\{process}")),
                window_title: Some(title.to_owned()),
                title_state: TitleState::Full,
            },
        }
    }

    fn policy(rules: Vec<PrivacyRule>, title_mode: TitleCaptureMode) -> PrivacyPolicy {
        PrivacyPolicy { title_mode, rules }
    }

    #[test]
    fn kept_activity_is_descriptive_and_keyed_by_row_id() {
        let evidence = WindowActivityEvidence::from_stored(
            &policy(vec![], TitleCaptureMode::Full),
            activity("Code.exe", "main.rs - app"),
        );
        assert_eq!(evidence.uid().as_str(), "activity:12");
        assert_eq!(evidence.kind(), EvidenceKind::WindowActivity);
        assert!(!evidence.kind().is_stored());
        assert_eq!(
            evidence.details().window_title.as_deref(),
            Some("main.rs - app")
        );
        assert_eq!(evidence.privacy_class(), PrivacyClass::Descriptive);
        assert!(evidence.started_at() < evidence.ended_at());
    }

    #[test]
    fn a_rule_added_after_recording_hides_identity() {
        let rule =
            PrivacyRule::new(MatchKind::ProcessName, "Taskmgr", PrivacyAction::Exclude).unwrap();
        let evidence = WindowActivityEvidence::from_stored(
            &policy(vec![rule], TitleCaptureMode::Full),
            activity("Taskmgr.exe", "Task Manager"),
        );
        let details = evidence.details();
        assert_eq!(details.title_state, TitleState::Excluded);
        assert_eq!(details.process_name, None);
        assert_eq!(details.executable_path, None);
        assert_eq!(details.window_title, None);
        assert_eq!(details.pid, None);
        assert_eq!(evidence.privacy_class(), PrivacyClass::Identifier);
    }

    #[test]
    fn redacted_title_mode_removes_titles() {
        let evidence = WindowActivityEvidence::from_stored(
            &policy(vec![], TitleCaptureMode::Redacted),
            activity("chrome.exe", "Pull Request #4 · me/app"),
        );
        assert_eq!(evidence.details().window_title, None);
        assert_eq!(evidence.details().title_state, TitleState::Redacted);
    }
}
