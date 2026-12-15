//! Worklog suggestions for one day (ADR-0018, Stage 9.3): the day's activity grouped by
//! project and category, linked to your own development events, with a confidence and a
//! structured explanation. Computed when read; nothing here is stored or decided.
//!
//! - **Atoms** are the ledger's activity segments, so each instant counts once. The live
//!   tail is never an atom. Idle and excluded time are listed on their own and never
//!   suggested.
//! - **Project** comes from the window context resolver (ADR-0017) as it is. Nothing is
//!   added from timing or evidence.
//! - **Category** comes from your rules (Stage 9.2), otherwise from your own evidence
//!   linked to the atom (Medium), otherwise `unclassified`.
//! - **Evidence** is a marker: your own event of the same project at most
//!   [`EVIDENCE_WINDOW_AFTER`] after the atom raises confidence. It never creates,
//!   extends or removes time, and its absence never lowers anything.
//! - **Grouping:** atoms with the same project and category join when the time between
//!   them holds at most [`MAX_INTERLEAVED_ACTIVE`] of other activity, less than
//!   [`MAX_IDLE_WITHIN`] of idle time and no long unobserved stretch. A suggestion's
//!   duration is its own atoms only; the time in between is reported as interleaved.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;

use chrono::{DateTime, NaiveDate, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use worklog_core::{Activity, ActivityId, IdlePeriod, IdlePeriodId, IdleReason, SessionId};
use worklog_evidence::{
    AmbiguityReason, ContextBasis, ContextResolution, EvidenceKind, EvidenceUid, ProjectId,
    RepositoryRef, UnresolvedReason, WindowContext,
};

use crate::allocation::{Allocation, AllocationChange, AllocationStatus, SliceReader};
use crate::category::{
    ActivityCategory, CategoryClassifier, CategoryRule, CategoryRuleId, CategorySuggestion,
    RuleMatchKind, UnclassifiedReason,
};
use crate::ledger::{DayLedger, LedgerTotals, ObservedSpan, RowRef, SegmentKind};

/// Version of these rules. Stored with decisions (Stage 9.4) so a later engine can tell
/// what a suggestion was based on.
pub const ENGINE_VERSION: u32 = 1;

/// Most other activity between two atoms of one suggestion.
pub const MAX_INTERLEAVED_ACTIVE: TimeDelta = TimeDelta::minutes(5);
/// Idle time between two atoms of one suggestion must be shorter than this.
pub const MAX_IDLE_WITHIN: TimeDelta = TimeDelta::minutes(15);
/// Your event links to an atom when it occurred from the atom's start to this long after
/// its end (committing right after editing).
pub const EVIDENCE_WINDOW_AFTER: TimeDelta = TimeDelta::minutes(10);
/// More switches an hour than this makes a suggestion fragmented.
pub const FRAGMENTED_SWITCHES_PER_HOUR: i64 = 30;
/// A suggestion shorter than this span is never called fragmented.
pub const MIN_FRAGMENTED_SPAN: TimeDelta = TimeDelta::minutes(10);
/// A single atom shorter than this, resolved by a keyword only, has Low confidence.
pub const SHORT_ATOM: TimeDelta = TimeDelta::minutes(1);
/// This many atoms with a repository basis support High project confidence.
pub const REPEATED_BASIS_ATOMS: usize = 3;

const HOUR_MS: i64 = 3_600_000;

type Range = (DateTime<Utc>, DateTime<Utc>);

/// One of your development events, as the engine needs it. Built from the current
/// evidence revision and how its project resolves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidenceMarker {
    /// The item.
    pub uid: EvidenceUid,
    /// What it is.
    pub kind: EvidenceKind,
    /// When it happened (a commit's author time).
    pub occurred_at: DateTime<Utc>,
    /// You did it. Other people's events are never linked or shown.
    pub mine: bool,
    /// Its project, when exactly one.
    pub project: Option<ProjectId>,
    /// Still returned upstream by the latest sync.
    pub upstream_present: bool,
}

/// What the engine reads.
#[derive(Debug, Clone, Copy)]
pub struct ReviewInput<'a> {
    /// The local date (for suggestion ids).
    pub date: NaiveDate,
    /// The day ledger (Stage 9.1).
    pub ledger: &'a DayLedger,
    /// The privacy-filtered activities the ledger was built from.
    pub activities: &'a [Activity],
    /// The idle periods the ledger was built from.
    pub idle_periods: &'a [IdlePeriod],
    /// Their window contexts (ADR-0017).
    pub contexts: &'a [WindowContext],
    /// Every category rule (disabled ones are ignored).
    pub rules: &'a [CategoryRule],
    /// Evidence that occurred around the day, or `None` when it could not be read.
    pub evidence: Option<&'a [EvidenceMarker]>,
    /// Your decisions touching the day (Stage 9.4). Draft and approved ones win over
    /// suggestions; a rejected one marks the suggestion it came from.
    pub allocations: &'a [Allocation],
}

/// How sure a suggestion is about one dimension.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Confidence {
    /// Nothing decided (ambiguous, unresolved, unclassified or conflicting).
    Unresolved,
    /// Weak support.
    Low,
    /// One clear basis.
    Medium,
    /// A basis with agreeing support.
    High,
    /// You decided it (a manual assignment).
    SetByYou,
}

/// Project and category confidence; `overall` is the lower of the two.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SuggestionConfidence {
    /// Project.
    pub project: Confidence,
    /// Category.
    pub category: Confidence,
    /// The lower of the two.
    pub overall: Confidence,
}

/// The project of a suggestion.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum SuggestedProject {
    /// One project.
    Resolved {
        /// The project.
        project: ProjectId,
    },
    /// Several candidates; nothing is chosen.
    Ambiguous {
        /// The candidates (may be empty when the repositories have no project).
        projects: Vec<ProjectId>,
    },
    /// No project.
    Unresolved,
}

/// The category of a suggestion.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum SuggestedCategory {
    /// One category.
    Suggested {
        /// The category.
        category: ActivityCategory,
    },
    /// Your rules disagree; nothing is chosen.
    Conflict {
        /// The categories named.
        categories: Vec<ActivityCategory>,
    },
    /// No rule and no evidence.
    Unclassified,
}

impl SuggestedProject {
    fn key(&self) -> String {
        match self {
            Self::Resolved { project } => format!("resolved:{}", project.0),
            Self::Ambiguous { projects } => {
                format!("ambiguous:{}", join(projects.iter().map(|p| p.0)))
            }
            Self::Unresolved => "unresolved".to_owned(),
        }
    }
}

impl SuggestedCategory {
    fn key(&self) -> String {
        match self {
            Self::Suggested { category } => category.as_str().to_owned(),
            Self::Conflict { categories } => {
                format!("conflict:{}", join(categories.iter().map(|c| c.as_str())))
            }
            Self::Unclassified => "unclassified".to_owned(),
        }
    }
}

fn join<T: std::fmt::Display>(items: impl Iterator<Item = T>) -> String {
    items.map(|i| i.to_string()).collect::<Vec<_>>().join(",")
}

/// Why an activity's project is ambiguous (without the title).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum AmbiguityCode {
    /// The title names several repositories.
    SeveralRepositories,
    /// Aliases or keywords of several projects matched.
    SeveralProjects,
}

/// Why an activity has no project (without the title).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum UnresolvedCode {
    /// Excluded application.
    Excluded,
    /// Title not kept.
    TitleRedacted,
    /// No title.
    NoTitle,
    /// A repository that is in no project.
    RepositoryNotInProject,
    /// Only short or common names matched.
    WeakMatchOnly,
    /// Nothing matched.
    NoMatch,
}

/// One reason in a suggestion's explanation. Only ids and names you created
/// (repositories, aliases, keywords, rules) appear; never a window title.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "code", rename_all = "camelCase")]
pub enum Explanation {
    /// You assigned these activities to the project.
    #[serde(rename_all = "camelCase")]
    ManualAssignment {
        /// Atoms.
        atoms: usize,
    },
    /// The title names a repository of the project.
    #[serde(rename_all = "camelCase")]
    RepositoryInTitle {
        /// The repository.
        repository: RepositoryRef,
        /// Atoms.
        atoms: usize,
    },
    /// The title names a repository inside one of the project's folder aliases.
    #[serde(rename_all = "camelCase")]
    FolderAlias {
        /// The repository.
        repository: RepositoryRef,
        /// The alias, as you entered it.
        alias: String,
        /// Atoms.
        atoms: usize,
    },
    /// The title contains one of the project's keywords.
    #[serde(rename_all = "camelCase")]
    TitleKeyword {
        /// The keyword, as you entered it.
        keyword: String,
        /// Atoms.
        atoms: usize,
    },
    /// The same repository basis across several atoms.
    #[serde(rename_all = "camelCase")]
    RepeatedBasis {
        /// Atoms with a repository basis.
        atoms: usize,
    },
    /// One short atom found by a keyword only.
    ShortSingleAtom,
    /// Several projects matched.
    #[serde(rename_all = "camelCase")]
    AmbiguousProject {
        /// Why.
        reason: AmbiguityCode,
        /// Atoms.
        atoms: usize,
    },
    /// No project.
    #[serde(rename_all = "camelCase")]
    UnresolvedProject {
        /// Why.
        reason: UnresolvedCode,
        /// The repository, for `repositoryNotInProject`.
        repository: Option<RepositoryRef>,
        /// Atoms.
        atoms: usize,
    },
    /// A category rule matched.
    #[serde(rename_all = "camelCase")]
    CategoryRule {
        /// The rule.
        rule_id: CategoryRuleId,
        /// What it matches.
        match_kind: RuleMatchKind,
        /// Atoms.
        atoms: usize,
    },
    /// Rules of different categories matched.
    #[serde(rename_all = "camelCase")]
    CategoryConflict {
        /// The rules involved.
        rule_ids: Vec<CategoryRuleId>,
    },
    /// The category comes from your linked events (no rule matched).
    #[serde(rename_all = "camelCase")]
    EvidenceCategory {
        /// The category.
        category: ActivityCategory,
        /// Atoms.
        atoms: usize,
    },
    /// Your linked events point at another category than the rule, or at several;
    /// they were not used for the category.
    #[serde(rename_all = "camelCase")]
    EvidenceDisagrees {
        /// Atoms.
        atoms: usize,
    },
    /// No rule matched and no event suggested a category.
    #[serde(rename_all = "camelCase")]
    NoCategoryRule {
        /// Atoms.
        atoms: usize,
    },
    /// Your events of the same project linked to the suggestion.
    #[serde(rename_all = "camelCase")]
    EvidenceLinked {
        /// The kind.
        kind: EvidenceKind,
        /// Distinct items.
        count: usize,
    },
    /// No development events: this does not lower confidence.
    NoDevEvents,
    /// Evidence could not be read; suggestions are shown without it.
    EvidenceUnavailable,
    /// Many switches in the span; project confidence is at most Medium.
    #[serde(rename_all = "camelCase")]
    Fragmented {
        /// Switches an hour.
        switches_per_hour: i64,
    },
    /// Part of the running session: its rows may still change.
    OpenSession,
}

/// Time inside a suggestion's span that is not its own.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Interleaved {
    /// Other activity (other suggestions, excluded applications, the live tail).
    pub active_ms: i64,
    /// Idle.
    pub idle_ms: i64,
    /// Unrecorded or not tracking.
    pub unobserved_ms: i64,
}

/// One atom of a suggestion: a time range of one activity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SuggestionMember {
    /// The activity.
    pub activity_id: ActivityId,
    /// Its session.
    pub session_id: SessionId,
    /// Start.
    pub start: DateTime<Utc>,
    /// End.
    pub end: DateTime<Utc>,
    /// Milliseconds.
    pub duration_ms: i64,
}

/// A suggested worklog entry. Computed, never stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Suggestion {
    /// SHA-256 of the date, the project, the category your rules give, and the members:
    /// linked evidence never changes it, and the same inputs
    /// always give the same id.
    pub suggestion_id: String,
    /// Project.
    pub project: SuggestedProject,
    /// Category.
    pub category: SuggestedCategory,
    /// First member's start.
    pub start: DateTime<Utc>,
    /// Last member's end.
    pub end: DateTime<Utc>,
    /// Its own atoms only.
    pub duration_ms: i64,
    /// The atoms, in time order.
    pub members: Vec<SuggestionMember>,
    /// Time in the span that is not its own.
    pub interleaved: Interleaved,
    /// Activity switches an hour in the span.
    pub switches_per_hour: i64,
    /// Over [`FRAGMENTED_SWITCHES_PER_HOUR`].
    pub fragmented: bool,
    /// Your linked events, by uid.
    pub evidence: Vec<EvidenceUid>,
    /// Confidence.
    pub confidence: SuggestionConfidence,
    /// Why, as codes.
    pub explanation: Vec<Explanation>,
    /// Includes rows of the running session.
    pub open_session: bool,
    /// You rejected this suggestion (its time stays unallocated).
    pub rejected: bool,
}

/// Idle time: shown, never suggested; only you can allocate it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IdleTime {
    /// The idle period.
    pub idle_period_id: IdlePeriodId,
    /// Its session.
    pub session_id: SessionId,
    /// Start.
    pub start: DateTime<Utc>,
    /// End.
    pub end: DateTime<Utc>,
    /// Milliseconds.
    pub duration_ms: i64,
    /// Inactivity or lock.
    pub reason: IdleReason,
}

/// Activity of an excluded application: counted, never suggested or shown in detail.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExcludedTime {
    /// The activity.
    pub activity_id: ActivityId,
    /// Its session.
    pub session_id: SessionId,
    /// Start.
    pub start: DateTime<Utc>,
    /// End.
    pub end: DateTime<Utc>,
    /// Milliseconds.
    pub duration_ms: i64,
}

/// One of your events on this day, linked or not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EvidenceMarkerView {
    /// The item.
    pub uid: EvidenceUid,
    /// What it is.
    pub kind: EvidenceKind,
    /// When (a commit's author time).
    pub occurred_at: DateTime<Utc>,
    /// Its project, when exactly one.
    pub project: Option<ProjectId>,
    /// Still returned upstream.
    pub upstream_present: bool,
    /// Suggestions it is linked to (none: shown as a marker only).
    pub suggestion_ids: Vec<String>,
}

/// How the day's observed time is shown.
///
/// `suggested_ms + excluded_ms + allocated_activity_ms = ledger.totals.observed.activity_ms`
/// and `idle_ms + allocated_idle_ms = ledger.totals.observed.idle_ms()`. The live tail is
/// shown, never suggested or allocated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewTotals {
    /// In suggestions.
    pub suggested_ms: i64,
    /// Excluded applications.
    pub excluded_ms: i64,
    /// Idle.
    pub idle_ms: i64,
    /// The running session's unsaved tail.
    pub live_tail_ms: i64,
    /// Observed activity your draft and approved decisions cover.
    pub allocated_activity_ms: i64,
    /// Idle time your draft and approved decisions cover.
    pub allocated_idle_ms: i64,
    /// Unobserved time you added (draft and approved), never part of observed time.
    pub unobserved_manual_ms: i64,
}

/// The day's suggestions and everything shown beside them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DayReview {
    /// The local date.
    pub date: NaiveDate,
    /// [`ENGINE_VERSION`].
    pub engine_version: u32,
    /// The ledger totals (observed, unobserved, live tail).
    pub ledger: LedgerTotals,
    /// First observed start to last observed end.
    pub observed_span: Option<ObservedSpan>,
    /// Data anomalies the ledger found.
    pub anomaly_count: usize,
    /// How observed time is shown.
    pub totals: ReviewTotals,
    /// Suggestions in time order.
    pub suggestions: Vec<Suggestion>,
    /// Idle time.
    pub idle: Vec<IdleTime>,
    /// Excluded applications.
    pub excluded: Vec<ExcludedTime>,
    /// Your events of the day.
    pub markers: Vec<EvidenceMarkerView>,
    /// Evidence was read.
    pub evidence_available: bool,
    /// Your decisions touching the day, with what changed since.
    pub allocations: Vec<AllocationView>,
}

/// A stored decision as the review shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AllocationView {
    /// The decision.
    pub allocation: Allocation,
    /// Its observed milliseconds.
    pub observed_ms: i64,
    /// Its unobserved milliseconds.
    pub unobserved_ms: i64,
    /// What changed since you decided (empty: nothing).
    pub changes: Vec<AllocationChange>,
    /// A slice's row no longer exists or no longer contains it.
    pub orphaned: bool,
}

// ----- atoms --------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Basis {
    Manual,
    Repository(RepositoryRef),
    FolderAlias(RepositoryRef, String),
    TitleKeyword(String),
}

#[derive(Debug, Clone)]
enum ProjectFacts {
    Resolved(ProjectId, Basis),
    Ambiguous(Vec<ProjectId>, AmbiguityCode),
    Unresolved(UnresolvedCode, Option<RepositoryRef>),
}

#[derive(Debug, Clone)]
struct Atom {
    seg: usize,
    activity: ActivityId,
    session: SessionId,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    ms: i64,
    project: ProjectFacts,
    rule: CategorySuggestion,
    /// From your rules only: the grouping key, so evidence never changes membership.
    category: SuggestedCategory,
    evidence: Vec<usize>,
}

/// The project an activity's window context points at.
pub(crate) fn project_suggestion(context: Option<&WindowContext>) -> SuggestedProject {
    project_facts(context).suggested()
}

fn project_facts(context: Option<&WindowContext>) -> ProjectFacts {
    let Some(context) = context else {
        return ProjectFacts::Unresolved(UnresolvedCode::NoMatch, None);
    };
    match &context.resolution {
        ContextResolution::Resolved { project, basis } => {
            let basis = match basis {
                ContextBasis::ManualAssignment => Basis::Manual,
                ContextBasis::Repository { repository, .. } => {
                    Basis::Repository(repository.clone())
                }
                ContextBasis::FolderAlias { repository, alias } => {
                    Basis::FolderAlias(repository.clone(), alias.clone())
                }
                ContextBasis::TitleKeyword { keyword } => Basis::TitleKeyword(keyword.clone()),
            };
            ProjectFacts::Resolved(*project, basis)
        }
        ContextResolution::Ambiguous { projects, reason } => ProjectFacts::Ambiguous(
            projects.iter().copied().collect(),
            match reason {
                AmbiguityReason::SeveralRepositories { .. } => AmbiguityCode::SeveralRepositories,
                AmbiguityReason::SeveralProjects => AmbiguityCode::SeveralProjects,
            },
        ),
        ContextResolution::Unresolved { reason } => {
            let (code, repository) = match reason {
                UnresolvedReason::Excluded => (UnresolvedCode::Excluded, None),
                UnresolvedReason::TitleRedacted => (UnresolvedCode::TitleRedacted, None),
                UnresolvedReason::NoTitle => (UnresolvedCode::NoTitle, None),
                UnresolvedReason::RepositoryNotInProject { repository, .. } => (
                    UnresolvedCode::RepositoryNotInProject,
                    Some(repository.clone()),
                ),
                UnresolvedReason::WeakMatchOnly { .. } => (UnresolvedCode::WeakMatchOnly, None),
                UnresolvedReason::NoMatch => (UnresolvedCode::NoMatch, None),
            };
            ProjectFacts::Unresolved(code, repository)
        }
    }
}

impl ProjectFacts {
    fn suggested(&self) -> SuggestedProject {
        match self {
            Self::Resolved(project, _) => SuggestedProject::Resolved { project: *project },
            Self::Ambiguous(projects, _) => SuggestedProject::Ambiguous {
                projects: projects.clone(),
            },
            Self::Unresolved(..) => SuggestedProject::Unresolved,
        }
    }
}

/// The category your own event of this kind suggests.
fn evidence_category(kind: EvidenceKind) -> Option<ActivityCategory> {
    match kind {
        EvidenceKind::Commit => Some(ActivityCategory::Development),
        EvidenceKind::Review
        | EvidenceKind::Approval
        | EvidenceKind::Unapproval
        | EvidenceKind::ReviewComment => Some(ActivityCategory::ReviewTesting),
        _ => None,
    }
}

pub(crate) fn rule_category(rule: &CategorySuggestion) -> SuggestedCategory {
    match rule {
        CategorySuggestion::Classified { category, .. } => SuggestedCategory::Suggested {
            category: *category,
        },
        CategorySuggestion::Conflict { categories, .. } => SuggestedCategory::Conflict {
            categories: categories.clone(),
        },
        CategorySuggestion::Unclassified { .. } => SuggestedCategory::Unclassified,
    }
}

// ----- prefix sums over the ledger ----------------------------------------------------

#[derive(Debug, Clone, Copy, Default)]
struct Sums {
    active: i64,
    idle: i64,
    unobserved_long: i64,
    unobserved_all: i64,
    activity_segments: i64,
}

struct Prefix {
    sums: Vec<Sums>,
    bounds: Vec<(DateTime<Utc>, DateTime<Utc>)>,
}

impl Sums {
    fn plus(self, o: Self) -> Self {
        Self {
            active: self.active + o.active,
            idle: self.idle + o.idle,
            unobserved_long: self.unobserved_long + o.unobserved_long,
            unobserved_all: self.unobserved_all + o.unobserved_all,
            activity_segments: self.activity_segments + o.activity_segments,
        }
    }
}

impl Prefix {
    fn new(ledger: &DayLedger) -> Self {
        let mut out = Vec::with_capacity(ledger.segments.len() + 1);
        let mut acc = Sums::default();
        out.push(acc);
        for segment in &ledger.segments {
            let ms = segment.duration_ms;
            match segment.kind {
                SegmentKind::Activity { .. } => {
                    acc.active += ms;
                    acc.activity_segments += 1;
                }
                SegmentKind::Idle { .. } => acc.idle += ms,
                SegmentKind::LiveTail { observation, .. } => match observation {
                    crate::ledger::Observation::Activity => acc.active += ms,
                    crate::ledger::Observation::Idle(_) => acc.idle += ms,
                },
                SegmentKind::UnrecordedGap { long, .. } => {
                    acc.unobserved_all += ms;
                    if long {
                        acc.unobserved_long += ms;
                    }
                }
                SegmentKind::NotTracking => {
                    acc.unobserved_all += ms;
                    acc.unobserved_long += ms;
                }
            }
            out.push(acc);
        }
        Self {
            sums: out,
            bounds: ledger.segments.iter().map(|s| (s.start, s.end)).collect(),
        }
    }

    /// `ms` of segment `seg`, attributed like the segment.
    fn part(&self, seg: usize, ms: i64) -> Sums {
        let whole = self.range(seg, seg + 1);
        let pick = |v: i64| if v != 0 { ms } else { 0 };
        Sums {
            active: pick(whole.active),
            idle: pick(whole.idle),
            unobserved_long: pick(whole.unobserved_long),
            unobserved_all: pick(whole.unobserved_all),
            activity_segments: 0,
        }
    }

    /// Sums over the time from `a` (inside segment `a_seg`) to `b` (inside `b_seg`).
    fn clipped(&self, a_seg: usize, a: DateTime<Utc>, b_seg: usize, b: DateTime<Utc>) -> Sums {
        if a_seg == b_seg {
            return self.part(a_seg, (b - a).num_milliseconds().max(0));
        }
        let head = self.part(a_seg, (self.bounds[a_seg].1 - a).num_milliseconds());
        let tail = self.part(b_seg, (b - self.bounds[b_seg].0).num_milliseconds());
        head.plus(self.range(a_seg + 1, b_seg)).plus(tail)
    }

    /// Sums over segments `from..to` (exclusive end).
    fn range(&self, from: usize, to: usize) -> Sums {
        let (a, b) = (self.sums[from.min(to)], self.sums[to]);
        Sums {
            active: b.active - a.active,
            idle: b.idle - a.idle,
            unobserved_long: b.unobserved_long - a.unobserved_long,
            unobserved_all: b.unobserved_all - a.unobserved_all,
            activity_segments: b.activity_segments - a.activity_segments,
        }
    }
}

// ----- the engine ---------------------------------------------------------------------

/// Builds the day's suggestions. Pure and deterministic: the same inputs in any order
/// give the same suggestions, ids and explanations.
#[must_use]
pub fn build_day_review(input: &ReviewInput<'_>) -> DayReview {
    let ledger = input.ledger;
    let classifier = CategoryClassifier::new(input.rules);
    let rule_kinds: HashMap<CategoryRuleId, RuleMatchKind> = input
        .rules
        .iter()
        .map(|r| (r.id, r.pattern.kind()))
        .collect();
    let activities: HashMap<ActivityId, &Activity> =
        input.activities.iter().map(|a| (a.id, a)).collect();
    let contexts: HashMap<ActivityId, &WindowContext> =
        input.contexts.iter().map(|c| (c.activity, c)).collect();
    let closed: HashMap<SessionId, bool> = ledger
        .sessions
        .iter()
        .map(|s| (s.session_id, s.closed))
        .collect();

    // Your events, canonical order.
    let mut markers: Vec<&EvidenceMarker> = input
        .evidence
        .unwrap_or_default()
        .iter()
        .filter(|m| m.mine && m.kind != EvidenceKind::WindowActivity)
        .collect();
    markers.sort_by(|a, b| (a.occurred_at, &a.uid).cmp(&(b.occurred_at, &b.uid)));
    markers.dedup_by(|a, b| a.uid == b.uid);

    // Time your draft and approved decisions cover, per row; it is never suggested.
    let mut covered: HashMap<RowRef, Vec<Range>> = HashMap::new();
    for allocation in input.allocations.iter().filter(|a| a.covers_time()) {
        for slice in &allocation.slices {
            covered
                .entry(slice.source)
                .or_default()
                .push((slice.start, slice.end));
        }
    }
    for ranges in covered.values_mut() {
        ranges.sort();
    }
    let uncovered = |row: RowRef, start: DateTime<Utc>, end: DateTime<Utc>| {
        let mut pieces = Vec::new();
        let mut cursor = start;
        for &(s, e) in covered.get(&row).map_or(&[][..], Vec::as_slice) {
            if e <= cursor || s >= end {
                continue;
            }
            if s > cursor {
                pieces.push((cursor, s));
            }
            cursor = cursor.max(e);
        }
        if cursor < end {
            pieces.push((cursor, end));
        }
        pieces
    };

    let prefix = Prefix::new(ledger);
    let mut atoms: Vec<Atom> = Vec::new();
    let mut idle = Vec::new();
    let mut excluded = Vec::new();
    let (mut live_tail_ms, mut allocated_activity_ms, mut allocated_idle_ms) = (0, 0, 0);
    for (seg, segment) in ledger.segments.iter().enumerate() {
        match segment.kind {
            SegmentKind::Activity {
                session_id,
                activity_id,
            } => {
                let pieces = uncovered(RowRef::Activity(activity_id), segment.start, segment.end);
                let free: i64 = pieces
                    .iter()
                    .map(|(s, e)| (*e - *s).num_milliseconds())
                    .sum();
                allocated_activity_ms += segment.duration_ms - free;
                let details = activities.get(&activity_id).map(|a| &a.details);
                let rule = details.map_or(
                    CategorySuggestion::Unclassified {
                        reason: UnclassifiedReason::NoMatch {
                            title_checked: false,
                        },
                    },
                    |d| classifier.classify(d),
                );
                let is_excluded = matches!(
                    rule,
                    CategorySuggestion::Unclassified {
                        reason: UnclassifiedReason::Excluded
                    }
                );
                for (start, end) in pieces {
                    let ms = (end - start).num_milliseconds();
                    if is_excluded {
                        excluded.push(ExcludedTime {
                            activity_id,
                            session_id,
                            start,
                            end,
                            duration_ms: ms,
                        });
                        continue;
                    }
                    let project = project_facts(contexts.get(&activity_id).copied());
                    let evidence: Vec<usize> = match &project {
                        ProjectFacts::Resolved(p, _) => {
                            let until = end + EVIDENCE_WINDOW_AFTER;
                            let first = markers.partition_point(|m| m.occurred_at < start);
                            markers[first..]
                                .iter()
                                .enumerate()
                                .take_while(|(_, m)| m.occurred_at <= until)
                                .filter(|(_, m)| m.project == Some(*p))
                                .map(|(i, _)| first + i)
                                .collect()
                        }
                        _ => Vec::new(),
                    };
                    atoms.push(Atom {
                        seg,
                        activity: activity_id,
                        session: session_id,
                        start,
                        end,
                        ms,
                        project,
                        rule: rule.clone(),
                        category: rule_category(&rule),
                        evidence,
                    });
                }
            }
            SegmentKind::Idle {
                session_id,
                idle_period_id,
                reason,
            } => {
                let pieces = uncovered(RowRef::Idle(idle_period_id), segment.start, segment.end);
                let free: i64 = pieces
                    .iter()
                    .map(|(s, e)| (*e - *s).num_milliseconds())
                    .sum();
                allocated_idle_ms += segment.duration_ms - free;
                idle.extend(pieces.into_iter().map(|(start, end)| IdleTime {
                    idle_period_id,
                    session_id,
                    start,
                    end,
                    duration_ms: (end - start).num_milliseconds(),
                    reason,
                }));
            }
            SegmentKind::LiveTail { .. } => live_tail_ms += segment.duration_ms,
            SegmentKind::UnrecordedGap { .. } | SegmentKind::NotTracking => {}
        }
    }

    // Group: an open group per key; an atom joins when what lies between is short.
    let mut groups: Vec<Vec<usize>> = Vec::new();
    let mut open: HashMap<(SuggestedProject, SuggestedCategory), usize> = HashMap::new();
    for (index, atom) in atoms.iter().enumerate() {
        let key = (atom.project.suggested(), atom.category.clone());
        let joins = open.get(&key).is_some_and(|&g| {
            let last = &atoms[*groups[g].last().unwrap_or(&index)];
            let between = prefix.clipped(last.seg, last.end, atom.seg, atom.start);
            between.active <= MAX_INTERLEAVED_ACTIVE.num_milliseconds()
                && between.idle < MAX_IDLE_WITHIN.num_milliseconds()
                && between.unobserved_long == 0
        });
        match open.get(&key) {
            Some(&g) if joins => groups[g].push(index),
            _ => {
                open.insert(key, groups.len());
                groups.push(vec![index]);
            }
        }
    }

    let mut suggestions: Vec<Suggestion> = groups
        .iter()
        .map(|members| {
            suggestion(
                input,
                &atoms,
                members,
                &markers,
                &prefix,
                &closed,
                &rule_kinds,
            )
        })
        .collect();

    // Markers of the day, with the suggestions they are linked to.
    let mut linked: BTreeMap<usize, BTreeSet<String>> = BTreeMap::new();
    for (members, s) in groups.iter().zip(&suggestions) {
        for &a in members {
            for &m in &atoms[a].evidence {
                linked.entry(m).or_default().insert(s.suggestion_id.clone());
            }
        }
    }
    let rejected: BTreeSet<&str> = input
        .allocations
        .iter()
        .filter(|a| a.status == AllocationStatus::Rejected)
        .filter_map(|a| a.suggestion_id.as_deref())
        .collect();
    for s in &mut suggestions {
        s.rejected = rejected.contains(s.suggestion_id.as_str());
    }
    suggestions.sort_by(|a, b| (a.start, &a.suggestion_id).cmp(&(b.start, &b.suggestion_id)));
    let day = ledger.day;
    let marker_views = markers
        .iter()
        .enumerate()
        .filter(|(_, m)| m.occurred_at >= day.start && m.occurred_at < day.end)
        .map(|(i, m)| EvidenceMarkerView {
            uid: m.uid.clone(),
            kind: m.kind,
            occurred_at: m.occurred_at,
            project: m.project,
            upstream_present: m.upstream_present,
            suggestion_ids: linked.remove(&i).unwrap_or_default().into_iter().collect(),
        })
        .collect();

    let suggested_ms = suggestions.iter().map(|s| s.duration_ms).sum();
    let reader = SliceReader::new(input);
    let mut allocations: Vec<AllocationView> = input
        .allocations
        .iter()
        .map(|allocation| {
            let changes = reader.changes(allocation);
            let orphaned = changes.iter().any(|c| {
                matches!(
                    c,
                    AllocationChange::SliceMissing { .. }
                        | AllocationChange::SliceOutsideRow { .. }
                )
            });
            AllocationView {
                observed_ms: allocation.observed_ms(),
                unobserved_ms: allocation.unobserved_ms(),
                allocation: allocation.clone(),
                changes,
                orphaned,
            }
        })
        .collect();
    allocations.sort_by_key(|v| {
        let a = &v.allocation;
        let start = a
            .slices
            .iter()
            .map(|s| s.start)
            .min()
            .or(a.unobserved.map(|r| r.start));
        (start, a.id)
    });
    let unobserved_manual_ms = input
        .allocations
        .iter()
        .filter(|a| a.covers_time())
        .map(Allocation::unobserved_ms)
        .sum();
    DayReview {
        date: input.date,
        engine_version: ENGINE_VERSION,
        ledger: ledger.totals,
        observed_span: ledger.observed_span,
        anomaly_count: ledger.anomalies.len(),
        totals: ReviewTotals {
            suggested_ms,
            excluded_ms: excluded.iter().map(|e| e.duration_ms).sum(),
            idle_ms: idle.iter().map(|i| i.duration_ms).sum(),
            live_tail_ms,
            allocated_activity_ms,
            allocated_idle_ms,
            unobserved_manual_ms,
        },
        suggestions,
        idle,
        excluded,
        markers: marker_views,
        evidence_available: input.evidence.is_some(),
        allocations,
    }
}

fn suggestion_id(
    date: NaiveDate,
    project: &SuggestedProject,
    category: &SuggestedCategory,
    members: &[SuggestionMember],
) -> String {
    let mut text = format!("{date}|{}|{}|", project.key(), category.key());
    let mut sorted: Vec<_> = members
        .iter()
        .map(|m| {
            (
                m.activity_id,
                m.start.timestamp_millis(),
                m.end.timestamp_millis(),
            )
        })
        .collect();
    sorted.sort_unstable();
    for (id, start, end) in sorted {
        let _ = write!(text, "activity:{}:{start}:{end};", id.0);
    }
    let digest = Sha256::digest(text.as_bytes());
    let mut hex = String::with_capacity(64);
    for byte in digest.iter() {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

fn suggestion(
    input: &ReviewInput<'_>,
    atoms: &[Atom],
    members: &[usize],
    markers: &[&EvidenceMarker],
    prefix: &Prefix,
    closed: &HashMap<SessionId, bool>,
    rule_kinds: &HashMap<CategoryRuleId, RuleMatchKind>,
) -> Suggestion {
    let atoms_of: Vec<&Atom> = members.iter().map(|&i| &atoms[i]).collect();
    let first = atoms_of[0];
    let last = atoms_of[atoms_of.len() - 1];
    let project = first.project.suggested();
    let group_category = first.category.clone();
    let duration_ms: i64 = atoms_of.iter().map(|a| a.ms).sum();
    let span = prefix.clipped(first.seg, first.start, last.seg, last.end);
    let span_ms = (last.end - first.start).num_milliseconds();
    let interleaved = Interleaved {
        active_ms: span.active - duration_ms,
        idle_ms: span.idle,
        unobserved_ms: span.unobserved_all,
    };
    let switches = (prefix.range(first.seg, last.seg + 1).activity_segments - 1).max(0);
    let switches_per_hour = if span_ms > 0 {
        switches * HOUR_MS / span_ms
    } else {
        0
    };
    let fragmented = span_ms >= MIN_FRAGMENTED_SPAN.num_milliseconds()
        && switches * HOUR_MS > FRAGMENTED_SWITCHES_PER_HOUR * span_ms;
    let open_session = atoms_of
        .iter()
        .any(|a| !closed.get(&a.session).copied().unwrap_or(false));

    let evidence_idx: BTreeSet<usize> = atoms_of
        .iter()
        .flat_map(|a| a.evidence.iter().copied())
        .collect();
    let mut evidence: Vec<EvidenceUid> = evidence_idx
        .iter()
        .map(|&i| markers[i].uid.clone())
        .collect();
    evidence.sort();

    let member_views: Vec<SuggestionMember> = atoms_of
        .iter()
        .map(|a| SuggestionMember {
            activity_id: a.activity,
            session_id: a.session,
            start: a.start,
            end: a.end,
            duration_ms: a.ms,
        })
        .collect();

    // ----- explanation and confidence -----
    let mut explanation = Vec::new();
    let project_confidence = match &project {
        SuggestedProject::Resolved { .. } => {
            let mut bases: BTreeMap<Basis, usize> = BTreeMap::new();
            for a in &atoms_of {
                if let ProjectFacts::Resolved(_, basis) = &a.project {
                    *bases.entry(basis.clone()).or_default() += 1;
                }
            }
            let mut repository_atoms = 0;
            for (basis, atoms) in &bases {
                explanation.push(match basis {
                    Basis::Manual => Explanation::ManualAssignment { atoms: *atoms },
                    Basis::Repository(repository) => {
                        repository_atoms += atoms;
                        Explanation::RepositoryInTitle {
                            repository: repository.clone(),
                            atoms: *atoms,
                        }
                    }
                    Basis::FolderAlias(repository, alias) => Explanation::FolderAlias {
                        repository: repository.clone(),
                        alias: alias.clone(),
                        atoms: *atoms,
                    },
                    Basis::TitleKeyword(keyword) => Explanation::TitleKeyword {
                        keyword: keyword.clone(),
                        atoms: *atoms,
                    },
                });
            }
            if repository_atoms >= REPEATED_BASIS_ATOMS {
                explanation.push(Explanation::RepeatedBasis {
                    atoms: repository_atoms,
                });
            }
            let all_manual = bases.keys().all(|b| *b == Basis::Manual);
            let keyword_only = bases.keys().all(|b| matches!(b, Basis::TitleKeyword(_)));
            if all_manual {
                Confidence::SetByYou
            } else if repository_atoms > 0
                && (!evidence.is_empty() || repository_atoms >= REPEATED_BASIS_ATOMS)
            {
                if fragmented {
                    Confidence::Medium
                } else {
                    Confidence::High
                }
            } else if atoms_of.len() == 1
                && keyword_only
                && duration_ms < SHORT_ATOM.num_milliseconds()
            {
                explanation.push(Explanation::ShortSingleAtom);
                Confidence::Low
            } else {
                Confidence::Medium
            }
        }
        SuggestedProject::Ambiguous { .. } => {
            let mut reasons: BTreeMap<AmbiguityCode, usize> = BTreeMap::new();
            for a in &atoms_of {
                if let ProjectFacts::Ambiguous(_, reason) = &a.project {
                    *reasons.entry(*reason).or_default() += 1;
                }
            }
            explanation.extend(
                reasons
                    .into_iter()
                    .map(|(reason, atoms)| Explanation::AmbiguousProject { reason, atoms }),
            );
            Confidence::Unresolved
        }
        SuggestedProject::Unresolved => {
            let mut reasons: BTreeMap<(UnresolvedCode, Option<RepositoryRef>), usize> =
                BTreeMap::new();
            for a in &atoms_of {
                if let ProjectFacts::Unresolved(code, repository) = &a.project {
                    *reasons.entry((*code, repository.clone())).or_default() += 1;
                }
            }
            explanation.extend(reasons.into_iter().map(|((reason, repository), atoms)| {
                Explanation::UnresolvedProject {
                    reason,
                    repository,
                    atoms,
                }
            }));
            Confidence::Unresolved
        }
    };

    // Category: your rules group; your linked events add support, or a category when
    // no rule matched. They never change membership.
    let mut rule_atoms: BTreeMap<CategoryRuleId, usize> = BTreeMap::new();
    let mut conflict_rules: BTreeSet<CategoryRuleId> = BTreeSet::new();
    for a in &atoms_of {
        match &a.rule {
            CategorySuggestion::Classified { rules, .. } => {
                for r in rules {
                    *rule_atoms.entry(*r).or_default() += 1;
                }
            }
            CategorySuggestion::Conflict { rules, .. } => {
                conflict_rules.extend(rules.iter().copied());
            }
            CategorySuggestion::Unclassified { .. } => {}
        }
    }
    let evidence_categories: BTreeSet<ActivityCategory> = evidence_idx
        .iter()
        .filter_map(|&i| evidence_category(markers[i].kind))
        .collect();
    let evidence_atoms = atoms_of.iter().filter(|a| !a.evidence.is_empty()).count();
    let single = (evidence_categories.len() == 1)
        .then(|| evidence_categories.first().copied())
        .flatten();
    let (category, category_confidence, from_evidence, disagrees) = match &group_category {
        SuggestedCategory::Suggested { category } => {
            let agrees = single == Some(*category);
            (
                group_category.clone(),
                if agrees {
                    Confidence::High
                } else {
                    Confidence::Medium
                },
                false,
                !evidence_categories.is_empty() && !agrees,
            )
        }
        SuggestedCategory::Conflict { .. } => {
            (group_category.clone(), Confidence::Unresolved, false, false)
        }
        SuggestedCategory::Unclassified => match single {
            Some(category) => (
                SuggestedCategory::Suggested { category },
                Confidence::Medium,
                true,
                false,
            ),
            None => (
                SuggestedCategory::Unclassified,
                Confidence::Unresolved,
                false,
                evidence_categories.len() > 1,
            ),
        },
    };
    for (rule_id, atoms) in rule_atoms {
        explanation.push(Explanation::CategoryRule {
            rule_id,
            match_kind: rule_kinds
                .get(&rule_id)
                .copied()
                .unwrap_or(RuleMatchKind::ProcessName),
            atoms,
        });
    }
    if !conflict_rules.is_empty() {
        explanation.push(Explanation::CategoryConflict {
            rule_ids: conflict_rules.into_iter().collect(),
        });
    }
    if from_evidence && let SuggestedCategory::Suggested { category } = category {
        explanation.push(Explanation::EvidenceCategory {
            category,
            atoms: evidence_atoms,
        });
    }
    if disagrees {
        explanation.push(Explanation::EvidenceDisagrees {
            atoms: evidence_atoms,
        });
    }
    if matches!(category, SuggestedCategory::Unclassified) {
        explanation.push(Explanation::NoCategoryRule {
            atoms: atoms_of.len(),
        });
    }

    // Evidence.
    if input.evidence.is_none() {
        explanation.push(Explanation::EvidenceUnavailable);
    } else {
        let mut kinds: BTreeMap<&str, (EvidenceKind, usize)> = BTreeMap::new();
        for &i in &evidence_idx {
            let kind = markers[i].kind;
            kinds.entry(kind.as_str()).or_insert((kind, 0)).1 += 1;
        }
        for (_, (kind, count)) in kinds {
            explanation.push(Explanation::EvidenceLinked { kind, count });
        }
        if evidence_idx.is_empty() && matches!(project, SuggestedProject::Resolved { .. }) {
            explanation.push(Explanation::NoDevEvents);
        }
    }
    if fragmented {
        explanation.push(Explanation::Fragmented { switches_per_hour });
    }
    if open_session {
        explanation.push(Explanation::OpenSession);
    }

    // The id uses your rules' category, so linked evidence never changes it.
    let suggestion_id = suggestion_id(input.date, &project, &group_category, &member_views);
    Suggestion {
        suggestion_id,
        project,
        category,
        start: first.start,
        end: last.end,
        duration_ms,
        members: member_views,
        interleaved,
        switches_per_hour,
        fragmented,
        evidence,
        confidence: SuggestionConfidence {
            project: project_confidence,
            category: category_confidence,
            overall: project_confidence.min(category_confidence),
        },
        explanation,
        open_session,
        rejected: false,
    }
}
