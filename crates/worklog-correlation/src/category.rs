//! Activity categories and the rules that suggest them (ADR-0018, Stage 9.2).
//!
//! A category is a suggestion, never a fact the system invents. In this stage it comes
//! only from **rules you wrote**: an application (process name) or a window-title
//! keyword mapped to a category. Anything else is `unclassified`. Idle time is never
//! categorized automatically. Evidence-backed categories (Stage 9.3) and your own
//! decisions (Stage 9.4) come later.
//!
//! Rules see only what the current privacy policy keeps (ADR-0002): a title keyword is
//! never matched against a redacted or missing title, and nothing is matched for an
//! excluded application. When rules of different categories match one activity, the
//! result is a conflict and nothing is chosen.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use worklog_core::{ActivityDetails, TitleState};

/// Longest pattern, in characters.
pub const MAX_PATTERN_CHARS: usize = 100;

/// Fewest letters and digits in a title keyword (as for project title keywords,
/// ADR-0014).
pub const MIN_TITLE_KEYWORD_CHARS: usize = 3;

/// What kind of work time was. A fixed set; a free-text note gives detail (later
/// stages).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityCategory {
    /// Coding and implementation.
    Development,
    /// Meetings and technical discussions.
    MeetingDiscussion,
    /// Reading documentation, research and investigation.
    ResearchDocumentation,
    /// Code review and testing.
    ReviewTesting,
    /// Planning and coordination.
    PlanningCoordination,
    /// Other work.
    OtherWork,
    /// Not classified. Never the target of a rule.
    Unclassified,
}

impl ActivityCategory {
    /// Every category, in display order.
    pub const ALL: [Self; 7] = [
        Self::Development,
        Self::MeetingDiscussion,
        Self::ResearchDocumentation,
        Self::ReviewTesting,
        Self::PlanningCoordination,
        Self::OtherWork,
        Self::Unclassified,
    ];

    /// The stored text form.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Development => "development",
            Self::MeetingDiscussion => "meeting_discussion",
            Self::ResearchDocumentation => "research_documentation",
            Self::ReviewTesting => "review_testing",
            Self::PlanningCoordination => "planning_coordination",
            Self::OtherWork => "other_work",
            Self::Unclassified => "unclassified",
        }
    }

    /// Parses the stored text form.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.as_str() == text)
    }

    /// A rule may suggest this category (every category but `unclassified`).
    #[must_use]
    pub fn is_rule_target(self) -> bool {
        self != Self::Unclassified
    }
}

/// What a rule is matched against.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleMatchKind {
    /// The executable file name, case-insensitive; `slack` also matches `slack.exe`.
    ProcessName,
    /// Whole words in the window title, as a phrase, case-insensitive.
    TitleKeyword,
}

impl RuleMatchKind {
    /// The stored text form.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ProcessName => "process_name",
            Self::TitleKeyword => "title_keyword",
        }
    }

    /// Parses the stored text form.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        [Self::ProcessName, Self::TitleKeyword]
            .into_iter()
            .find(|k| k.as_str() == text)
    }
}

/// Row id of an `activity_category_rules` row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CategoryRuleId(pub i64);

/// Why a rule could not be created.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CategoryRuleError {
    /// The pattern is not usable; the text says why.
    #[error("{0}")]
    InvalidPattern(&'static str),
    /// `unclassified` cannot be the target of a rule.
    #[error("choose a category for the rule")]
    InvalidCategory,
}

/// A validated pattern and its comparison key.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CategoryPattern {
    kind: RuleMatchKind,
    value: String,
    key: String,
}

impl CategoryPattern {
    /// Validates a pattern and computes its key.
    ///
    /// - Process name: one file name (no `\`, `/` or `:`), compared ignoring case and a
    ///   trailing `.exe`, so `Slack`, `slack.exe` and `SLACK.EXE` are the same rule.
    /// - Title keyword: the lowercase words (runs of letters and digits, as for project
    ///   aliases), at least three letters or digits in all.
    ///
    /// # Errors
    /// [`CategoryRuleError::InvalidPattern`] with the reason.
    pub fn new(kind: RuleMatchKind, value: &str) -> Result<Self, CategoryRuleError> {
        let value = value.trim();
        let invalid = CategoryRuleError::InvalidPattern;
        if value.is_empty() {
            return Err(invalid("enter an application or a title keyword"));
        }
        if value.chars().count() > MAX_PATTERN_CHARS {
            return Err(invalid("a pattern can be at most 100 characters"));
        }
        let key = match kind {
            RuleMatchKind::ProcessName => {
                if value.contains(['\\', '/', ':']) {
                    return Err(invalid(
                        "enter the application's file name (like slack.exe), not a path",
                    ));
                }
                let key = process_key(value);
                if key.is_empty() {
                    return Err(invalid("enter the application's file name"));
                }
                key
            }
            RuleMatchKind::TitleKeyword => {
                let words = words(value);
                if words.iter().map(|w| w.chars().count()).sum::<usize>() < MIN_TITLE_KEYWORD_CHARS
                {
                    return Err(invalid(
                        "a title keyword needs at least 3 letters or digits",
                    ));
                }
                words.join(" ")
            }
        };
        Ok(Self {
            kind,
            value: value.to_owned(),
            key,
        })
    }

    /// What it is matched against.
    #[must_use]
    pub fn kind(&self) -> RuleMatchKind {
        self.kind
    }

    /// The pattern as entered (trimmed).
    #[must_use]
    pub fn value(&self) -> &str {
        &self.value
    }

    /// The comparison key: two patterns of one kind with the same key are the same rule.
    #[must_use]
    pub fn key(&self) -> &str {
        &self.key
    }
}

/// Where a rule came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleOrigin {
    /// You wrote it.
    User,
    /// Added from the starter set at your request (added switched off).
    Starter,
}

impl RuleOrigin {
    /// The stored text form.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Starter => "starter",
        }
    }

    /// Parses the stored text form.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        [Self::User, Self::Starter]
            .into_iter()
            .find(|o| o.as_str() == text)
    }
}

/// A rule: activities matching the pattern suggest the category.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CategoryRule {
    /// Row id.
    pub id: CategoryRuleId,
    /// What is matched.
    pub pattern: CategoryPattern,
    /// The suggested category (never `unclassified`).
    pub category: ActivityCategory,
    /// Switched on.
    pub enabled: bool,
    /// Who added it.
    pub origin: RuleOrigin,
}

/// One rule of the starter set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StarterRule {
    /// What is matched.
    pub kind: RuleMatchKind,
    /// The pattern.
    pub pattern: &'static str,
    /// The suggested category.
    pub category: ActivityCategory,
}

/// The starter set. Opt-in: nothing is added until you ask, and what is added is
/// switched off until you switch it on. Only applications and phrases whose purpose is
/// specific are listed; browsers, editors, mail and other general applications are not.
pub const STARTER_RULES: &[StarterRule] = &[
    StarterRule {
        kind: RuleMatchKind::ProcessName,
        pattern: "ms-teams.exe",
        category: ActivityCategory::MeetingDiscussion,
    },
    StarterRule {
        kind: RuleMatchKind::ProcessName,
        pattern: "Teams.exe",
        category: ActivityCategory::MeetingDiscussion,
    },
    StarterRule {
        kind: RuleMatchKind::ProcessName,
        pattern: "Zoom.exe",
        category: ActivityCategory::MeetingDiscussion,
    },
    StarterRule {
        kind: RuleMatchKind::ProcessName,
        pattern: "slack.exe",
        category: ActivityCategory::MeetingDiscussion,
    },
    StarterRule {
        kind: RuleMatchKind::TitleKeyword,
        pattern: "Pull Request",
        category: ActivityCategory::ReviewTesting,
    },
    StarterRule {
        kind: RuleMatchKind::TitleKeyword,
        pattern: "Merge Request",
        category: ActivityCategory::ReviewTesting,
    },
    StarterRule {
        kind: RuleMatchKind::TitleKeyword,
        pattern: "Stack Overflow",
        category: ActivityCategory::ResearchDocumentation,
    },
];

/// Why an activity has no category.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum UnclassifiedReason {
    /// An exclude rule hides the application; nothing is matched.
    Excluded,
    /// No enabled rule matched. `title_checked` says whether a title was available to
    /// title-keyword rules (it is not when redacted or missing).
    #[serde(rename_all = "camelCase")]
    NoMatch {
        /// A title was available.
        title_checked: bool,
    },
}

/// The category rules suggest for one activity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum CategorySuggestion {
    /// Every matching rule names this category.
    #[serde(rename_all = "camelCase")]
    Classified {
        /// The category.
        category: ActivityCategory,
        /// The rules that matched, by id.
        rules: Vec<CategoryRuleId>,
    },
    /// Rules of different categories matched; nothing is chosen.
    #[serde(rename_all = "camelCase")]
    Conflict {
        /// The categories named.
        categories: Vec<ActivityCategory>,
        /// The rules that matched, by id.
        rules: Vec<CategoryRuleId>,
    },
    /// No category.
    #[serde(rename_all = "camelCase")]
    Unclassified {
        /// Why.
        reason: UnclassifiedReason,
    },
}

impl CategorySuggestion {
    /// The rules that matched.
    #[must_use]
    pub fn rules(&self) -> &[CategoryRuleId] {
        match self {
            Self::Classified { rules, .. } | Self::Conflict { rules, .. } => rules,
            Self::Unclassified { .. } => &[],
        }
    }
}

/// The enabled rules, ready to match. Pure: no I/O, no state between activities.
#[derive(Debug, Clone, Default)]
pub struct CategoryClassifier {
    processes: BTreeMap<String, Vec<(CategoryRuleId, ActivityCategory)>>,
    keywords: Vec<(Vec<String>, CategoryRuleId, ActivityCategory)>,
}

impl CategoryClassifier {
    /// A classifier of the **enabled** rules in `rules`. Disabled rules and rules
    /// targeting `unclassified` are ignored.
    #[must_use]
    pub fn new<'a>(rules: impl IntoIterator<Item = &'a CategoryRule>) -> Self {
        let mut classifier = Self::default();
        for rule in rules {
            if !rule.enabled || !rule.category.is_rule_target() {
                continue;
            }
            match rule.pattern.kind() {
                RuleMatchKind::ProcessName => classifier
                    .processes
                    .entry(rule.pattern.key().to_owned())
                    .or_default()
                    .push((rule.id, rule.category)),
                RuleMatchKind::TitleKeyword => classifier.keywords.push((
                    rule.pattern.key().split(' ').map(str::to_owned).collect(),
                    rule.id,
                    rule.category,
                )),
            }
        }
        classifier
    }

    /// No enabled rule.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.processes.is_empty() && self.keywords.is_empty()
    }

    /// The category the rules suggest for an activity, from its privacy-filtered
    /// details: the process name unless excluded, the title only when kept in full.
    #[must_use]
    pub fn classify(&self, details: &ActivityDetails) -> CategorySuggestion {
        if details.title_state == TitleState::Excluded {
            return CategorySuggestion::Unclassified {
                reason: UnclassifiedReason::Excluded,
            };
        }
        let mut matched: BTreeMap<CategoryRuleId, ActivityCategory> = BTreeMap::new();
        if let Some(name) = &details.process_name
            && let Some(rules) = self.processes.get(&process_key(name))
        {
            matched.extend(rules.iter().copied());
        }
        let title = match (&details.window_title, details.title_state) {
            (Some(title), TitleState::Full) => Some(words(title)),
            _ => None,
        };
        if let Some(title) = &title {
            for (keyword, id, category) in &self.keywords {
                if contains_phrase(title, keyword) {
                    matched.insert(*id, *category);
                }
            }
        }
        let categories: BTreeSet<ActivityCategory> = matched.values().copied().collect();
        let rules: Vec<CategoryRuleId> = matched.keys().copied().collect();
        match categories.len() {
            0 => CategorySuggestion::Unclassified {
                reason: UnclassifiedReason::NoMatch {
                    title_checked: title.is_some(),
                },
            },
            1 => CategorySuggestion::Classified {
                category: *categories
                    .first()
                    .unwrap_or(&ActivityCategory::Unclassified),
                rules,
            },
            _ => CategorySuggestion::Conflict {
                categories: categories.into_iter().collect(),
                rules,
            },
        }
    }
}

/// Lowercase file name without a trailing `.exe`.
fn process_key(name: &str) -> String {
    let lower = name.trim().to_lowercase();
    lower
        .strip_suffix(".exe")
        .map_or(lower.clone(), str::to_owned)
        .trim()
        .to_owned()
}

/// Lowercase runs of letters and digits; the same words project aliases use (ADR-0014).
fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect()
}

fn contains_phrase(title: &[String], phrase: &[String]) -> bool {
    !phrase.is_empty() && title.windows(phrase.len()).any(|window| window == phrase)
}
