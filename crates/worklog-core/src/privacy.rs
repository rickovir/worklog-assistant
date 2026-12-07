//! Privacy policy: decides what part of a foreground observation may be persisted, and
//! re-applies the same decision to stored rows on read so later rules also hide older data.
//!
//! Precedence when several rules match: `exclude` > `redact_title` > keep.

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::foreground::ForegroundWindow;
use crate::ids::PrivacyRuleId;
use crate::model::{Activity, ActivityDetails, TitleState, text_enum};

text_enum!(
    /// Global window-title capture mode.
    TitleCaptureMode {
        /// Store full titles unless a rule says otherwise.
        Full => "full",
        /// Never store titles.
        Redacted => "redacted",
    }
);

#[expect(clippy::derivable_impls, reason = "text_enum! fixes the derive list")]
impl Default for TitleCaptureMode {
    fn default() -> Self {
        Self::Full
    }
}

text_enum!(
    /// What a privacy rule matches against.
    MatchKind {
        /// Executable file name, case-insensitive; `slack` also matches `slack.exe`.
        ProcessName => "process_name",
        /// Full executable path, case-insensitive; a pattern ending in `\` or `/`
        /// matches every executable under that folder.
        ExecutablePath => "executable_path",
        /// Case-insensitive substring of the window title.
        TitleContains => "title_contains",
    }
);

text_enum!(
    /// What happens to a matching observation.
    PrivacyAction {
        /// Drop process, path and title; keep only the time span.
        Exclude => "exclude",
        /// Keep process and path, drop the title.
        RedactTitle => "redact_title",
    }
);

/// A user-defined privacy rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrivacyRule {
    /// Row id; `None` before the rule is stored.
    pub id: Option<PrivacyRuleId>,
    /// What to match.
    pub match_kind: MatchKind,
    /// Pattern text (never empty, already trimmed).
    pub pattern: String,
    /// Action on match.
    pub action: PrivacyAction,
    /// Disabled rules are ignored.
    pub enabled: bool,
}

/// An invalid [`PrivacyRule`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RuleError {
    /// The pattern is empty or only whitespace.
    #[error("privacy rule pattern must not be empty")]
    EmptyPattern,
}

impl PrivacyRule {
    /// Creates an enabled, unsaved rule with a trimmed pattern.
    ///
    /// # Errors
    ///
    /// [`RuleError::EmptyPattern`] when the pattern is blank.
    pub fn new(
        match_kind: MatchKind,
        pattern: &str,
        action: PrivacyAction,
    ) -> Result<Self, RuleError> {
        let pattern = pattern.trim();
        if pattern.is_empty() {
            return Err(RuleError::EmptyPattern);
        }
        Ok(Self {
            id: None,
            match_kind,
            pattern: pattern.to_owned(),
            action,
            enabled: true,
        })
    }

    fn matches(
        &self,
        process_name: Option<&str>,
        executable_path: Option<&str>,
        title: Option<&str>,
    ) -> bool {
        let pattern = self.pattern.to_lowercase();
        match self.match_kind {
            MatchKind::ProcessName => process_name.is_some_and(|name| {
                let name = name.to_lowercase();
                name == pattern || name.strip_suffix(".exe") == Some(pattern.as_str())
            }),
            MatchKind::ExecutablePath => executable_path.is_some_and(|path| {
                let path = path.to_lowercase().replace('/', "\\");
                let pattern = pattern.replace('/', "\\");
                if pattern.ends_with('\\') {
                    path.starts_with(&pattern)
                } else {
                    path == pattern
                }
            }),
            MatchKind::TitleContains => title.is_some_and(|t| t.to_lowercase().contains(&pattern)),
        }
    }
}

/// The complete privacy configuration: global mode plus rules.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrivacyPolicy {
    /// Global title capture mode.
    pub title_mode: TitleCaptureMode,
    /// Rules; disabled ones are ignored.
    pub rules: Vec<PrivacyRule>,
}

/// Outcome of evaluating the policy against one observation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Decision {
    Keep,
    RedactTitle,
    Exclude,
}

impl PrivacyPolicy {
    fn decide(
        &self,
        process_name: Option<&str>,
        executable_path: Option<&str>,
        title: Option<&str>,
    ) -> Decision {
        let by_rules = self
            .rules
            .iter()
            .filter(|rule| rule.enabled && rule.matches(process_name, executable_path, title))
            .map(|rule| match rule.action {
                PrivacyAction::Exclude => Decision::Exclude,
                PrivacyAction::RedactTitle => Decision::RedactTitle,
            })
            .max()
            .unwrap_or(Decision::Keep);
        let by_mode = match self.title_mode {
            TitleCaptureMode::Full => Decision::Keep,
            TitleCaptureMode::Redacted => Decision::RedactTitle,
        };
        by_rules.max(by_mode)
    }

    /// Turns a raw observation into the details that may be persisted. Raw titles of
    /// excluded or redacted windows never leave this function.
    #[must_use]
    pub fn sanitize(&self, window: &ForegroundWindow) -> ActivityDetails {
        let process_name = window.process.name.as_deref();
        let executable_path = window
            .process
            .executable_path
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned());
        let title = window.title.as_deref().filter(|t| !t.trim().is_empty());

        match self.decide(process_name, executable_path.as_deref(), title) {
            Decision::Exclude => excluded_details(),
            decision => {
                let (window_title, title_state) = match (decision, title) {
                    (_, None) => (None, TitleState::Unavailable),
                    (Decision::Keep, Some(t)) => (Some(t.to_owned()), TitleState::Full),
                    (_, Some(_)) => (None, TitleState::Redacted),
                };
                ActivityDetails {
                    pid: Some(window.process.pid),
                    process_name: process_name.map(str::to_owned),
                    executable_path,
                    window_title,
                    title_state,
                }
            }
        }
    }

    /// Re-applies the policy to a stored activity before it is shown or exported. It can
    /// only remove information, never restore it.
    #[must_use]
    pub fn filter_stored(&self, mut activity: Activity) -> Activity {
        let details = &activity.details;
        let decision = self.decide(
            details.process_name.as_deref(),
            details.executable_path.as_deref(),
            details.window_title.as_deref(),
        );
        match decision {
            Decision::Exclude => activity.details = excluded_details(),
            Decision::RedactTitle if activity.details.title_state == TitleState::Full => {
                activity.details.window_title = None;
                activity.details.title_state = TitleState::Redacted;
            }
            Decision::RedactTitle | Decision::Keep => {}
        }
        activity
    }
}

fn excluded_details() -> ActivityDetails {
    ActivityDetails {
        pid: None,
        process_name: None,
        executable_path: None,
        window_title: None,
        title_state: TitleState::Excluded,
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use chrono::DateTime;

    use super::*;
    use crate::foreground::ProcessInfo;
    use crate::ids::{ActivityId, SessionId};

    fn window(name: &str, path: &str, title: Option<&str>) -> ForegroundWindow {
        ForegroundWindow {
            process: ProcessInfo {
                pid: 7,
                name: Some(name.into()),
                executable_path: Some(PathBuf::from(path)),
            },
            title: title.map(Into::into),
        }
    }

    fn rule(kind: MatchKind, pattern: &str, action: PrivacyAction) -> PrivacyRule {
        PrivacyRule::new(kind, pattern, action).unwrap()
    }

    #[test]
    fn default_policy_keeps_full_title() {
        let details = PrivacyPolicy::default().sanitize(&window(
            "Code.exe",
            r"C:\VS\Code.exe",
            Some("main.rs"),
        ));
        assert_eq!(details.title_state, TitleState::Full);
        assert_eq!(details.window_title.as_deref(), Some("main.rs"));
        assert_eq!(details.process_name.as_deref(), Some("Code.exe"));
        assert_eq!(details.pid, Some(7));
    }

    #[test]
    fn global_redacted_mode_drops_every_title_but_keeps_process() {
        let policy = PrivacyPolicy {
            title_mode: TitleCaptureMode::Redacted,
            rules: vec![],
        };
        let details = policy.sanitize(&window("Code.exe", r"C:\VS\Code.exe", Some("secret.txt")));
        assert_eq!(details.title_state, TitleState::Redacted);
        assert_eq!(details.window_title, None);
        assert_eq!(details.process_name.as_deref(), Some("Code.exe"));
    }

    #[test]
    fn process_rule_matches_with_or_without_exe_and_ignores_case() {
        let policy = PrivacyPolicy {
            title_mode: TitleCaptureMode::Full,
            rules: vec![rule(
                MatchKind::ProcessName,
                "KeePass",
                PrivacyAction::Exclude,
            )],
        };
        let details = policy.sanitize(&window("keepass.EXE", r"C:\KP\keepass.exe", Some("Vault")));
        assert_eq!(details.title_state, TitleState::Excluded);
        assert_eq!(details.process_name, None);
        assert_eq!(details.executable_path, None);
        assert_eq!(details.window_title, None);
        assert_eq!(details.pid, None);
    }

    #[test]
    fn executable_path_rule_supports_folder_prefix() {
        let policy = PrivacyPolicy {
            title_mode: TitleCaptureMode::Full,
            rules: vec![rule(
                MatchKind::ExecutablePath,
                "c:/private/",
                PrivacyAction::RedactTitle,
            )],
        };
        let inside = policy.sanitize(&window("a.exe", r"C:\Private\tools\a.exe", Some("x")));
        let outside = policy.sanitize(&window("a.exe", r"C:\PrivateNot\a.exe", Some("x")));
        assert_eq!(inside.title_state, TitleState::Redacted);
        assert_eq!(outside.title_state, TitleState::Full);
    }

    #[test]
    fn exclude_wins_over_redact_when_both_match() {
        let policy = PrivacyPolicy {
            title_mode: TitleCaptureMode::Full,
            rules: vec![
                rule(MatchKind::TitleContains, "bank", PrivacyAction::RedactTitle),
                rule(MatchKind::ProcessName, "chrome", PrivacyAction::Exclude),
            ],
        };
        let details = policy.sanitize(&window("chrome.exe", r"C:\c\chrome.exe", Some("My Bank")));
        assert_eq!(details.title_state, TitleState::Excluded);
    }

    #[test]
    fn disabled_rules_are_ignored() {
        let mut excluded = rule(MatchKind::ProcessName, "code", PrivacyAction::Exclude);
        excluded.enabled = false;
        let policy = PrivacyPolicy {
            title_mode: TitleCaptureMode::Full,
            rules: vec![excluded],
        };
        let details = policy.sanitize(&window("Code.exe", r"C:\VS\Code.exe", Some("t")));
        assert_eq!(details.title_state, TitleState::Full);
    }

    #[test]
    fn blank_title_is_unavailable_not_redacted() {
        let details = PrivacyPolicy::default().sanitize(&window("x.exe", r"C:\x.exe", Some("   ")));
        assert_eq!(details.title_state, TitleState::Unavailable);
        assert_eq!(details.window_title, None);
    }

    #[test]
    fn blank_rule_pattern_is_rejected() {
        assert_eq!(
            PrivacyRule::new(MatchKind::TitleContains, "  ", PrivacyAction::Exclude),
            Err(RuleError::EmptyPattern)
        );
    }

    #[test]
    fn filter_stored_applies_rules_added_after_the_data_was_saved() {
        let at = DateTime::from_timestamp_millis(0).unwrap();
        let stored = Activity {
            id: ActivityId(1),
            session_id: SessionId(1),
            started_at: at,
            ended_at: at,
            details: PrivacyPolicy::default().sanitize(&window(
                "Slack.exe",
                r"C:\S\Slack.exe",
                Some("DM with Alex"),
            )),
        };
        let redact = PrivacyPolicy {
            title_mode: TitleCaptureMode::Full,
            rules: vec![rule(
                MatchKind::TitleContains,
                "dm with",
                PrivacyAction::RedactTitle,
            )],
        };
        let filtered = redact.filter_stored(stored.clone());
        assert_eq!(filtered.details.title_state, TitleState::Redacted);
        assert_eq!(filtered.details.window_title, None);
        assert_eq!(filtered.details.process_name.as_deref(), Some("Slack.exe"));

        let exclude = PrivacyPolicy {
            title_mode: TitleCaptureMode::Full,
            rules: vec![rule(
                MatchKind::ProcessName,
                "slack",
                PrivacyAction::Exclude,
            )],
        };
        assert_eq!(
            exclude.filter_stored(stored).details.title_state,
            TitleState::Excluded
        );
    }

    #[test]
    fn filter_stored_never_restores_removed_data() {
        let at = DateTime::from_timestamp_millis(0).unwrap();
        let stored = Activity {
            id: ActivityId(1),
            session_id: SessionId(1),
            started_at: at,
            ended_at: at,
            details: excluded_details(),
        };
        assert_eq!(
            PrivacyPolicy::default().filter_stored(stored.clone()),
            stored
        );
    }
}
