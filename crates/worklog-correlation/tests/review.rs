//! Day review (Stages 9.3 and 9.4): grouping, evidence links, confidence, explanations,
//! ids, and your decisions winning over suggestions.
mod common;

use chrono::{DateTime, TimeDelta, Utc};
use common::*;
use worklog_core::{
    Activity, ActivityDetails, ActivityId, IdleReason, SessionId, SessionStatus, TitleState,
};
use worklog_correlation::{
    ActivityCategory, Allocation, AllocationBasis, AllocationChange, AllocationId,
    AllocationOrigin, AllocationStatus, CategoryPattern, CategoryRule, CategoryRuleId, Confidence,
    DayReview, EvidenceMarker, Explanation, ReviewInput, RowRef, RuleMatchKind, RuleOrigin, Slice,
    SliceReader, SliceReading, SuggestedCategory, SuggestedProject, Suggestion, UnresolvedCode,
    build_day_review,
};
use worklog_evidence::{
    AmbiguityReason, CommitSha, ContextBasis, ContextResolution, EvidenceItem, EvidenceKind,
    EvidenceUid, ProjectId, RemoteRepositoryKey, RepositoryRef, UnresolvedReason, WindowContext,
};

const DAY: &str = "2026-12-08";
const TITLE: &str = "secret-plan.txt - Notepad";

fn t(minutes: i64) -> DateTime<Utc> {
    utc("2026-12-08T09:00:00Z") + TimeDelta::minutes(minutes)
}

fn ts(seconds: i64) -> DateTime<Utc> {
    utc("2026-12-08T09:00:00Z") + TimeDelta::seconds(seconds)
}

fn repo() -> RepositoryRef {
    RepositoryRef::Remote(
        RemoteRepositoryKey::from_remote_url("https://github.com/acme/worklog-assistant")
            .expect("valid url"),
    )
}

#[derive(Clone)]
enum Ctx {
    Repo(i64),
    Keyword(i64),
    Manual(i64),
    Ambiguous(Vec<i64>),
    None,
    Excluded,
}

#[derive(Clone)]
struct Row {
    id: i64,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    process: &'static str,
    ctx: Ctx,
}

fn row(id: i64, from: i64, to: i64, process: &'static str, ctx: Ctx) -> Row {
    Row {
        id,
        start: t(from),
        end: t(to),
        process,
        ctx,
    }
}

fn resolved(project: i64, basis: ContextBasis) -> ContextResolution {
    ContextResolution::Resolved {
        project: ProjectId(project),
        basis,
    }
}

fn inputs(rows: &[Row]) -> (Vec<Activity>, Vec<WindowContext>) {
    let mut activities = Vec::new();
    let mut contexts = Vec::new();
    for r in rows {
        let excluded = matches!(r.ctx, Ctx::Excluded);
        activities.push(Activity {
            id: ActivityId(r.id),
            session_id: SessionId(1),
            started_at: r.start,
            ended_at: r.end,
            details: ActivityDetails {
                pid: None,
                process_name: (!excluded).then(|| r.process.to_owned()),
                executable_path: None,
                window_title: (!excluded).then(|| TITLE.to_owned()),
                title_state: if excluded {
                    TitleState::Excluded
                } else {
                    TitleState::Full
                },
            },
        });
        let resolution = match &r.ctx {
            Ctx::Repo(p) => resolved(
                *p,
                ContextBasis::Repository {
                    repository: repo(),
                    matched: "worklog assistant".to_owned(),
                },
            ),
            Ctx::Keyword(p) => resolved(
                *p,
                ContextBasis::TitleKeyword {
                    keyword: "Alpha".to_owned(),
                },
            ),
            Ctx::Manual(p) => resolved(*p, ContextBasis::ManualAssignment),
            Ctx::Ambiguous(ps) => ContextResolution::Ambiguous {
                projects: ps.iter().map(|p| ProjectId(*p)).collect(),
                reason: AmbiguityReason::SeveralProjects,
            },
            Ctx::None => ContextResolution::Unresolved {
                reason: UnresolvedReason::NoMatch,
            },
            Ctx::Excluded => ContextResolution::Unresolved {
                reason: UnresolvedReason::Excluded,
            },
        };
        contexts.push(WindowContext {
            activity: ActivityId(r.id),
            repository: None,
            hits: vec![],
            resolution,
        });
    }
    (activities, contexts)
}

fn rule(id: i64, process: &str, category: ActivityCategory) -> CategoryRule {
    CategoryRule {
        id: CategoryRuleId(id),
        pattern: CategoryPattern::new(RuleMatchKind::ProcessName, process).expect("valid"),
        category,
        enabled: true,
        origin: RuleOrigin::User,
    }
}

fn commit(n: u8, at: DateTime<Utc>, project: Option<i64>) -> EvidenceMarker {
    let sha = CommitSha::parse(&format!("{n:02x}").repeat(20)).expect("valid sha");
    EvidenceMarker {
        uid: EvidenceItem::commit(&sha).uid().clone(),
        kind: EvidenceKind::Commit,
        occurred_at: at,
        mine: true,
        project: project.map(ProjectId),
        upstream_present: true,
    }
}

fn review_marker(id: u64, at: DateTime<Utc>, project: i64) -> EvidenceMarker {
    EvidenceMarker {
        uid: EvidenceItem::github_review(id).uid().clone(),
        kind: EvidenceKind::Review,
        occurred_at: at,
        mine: true,
        project: Some(ProjectId(project)),
        upstream_present: true,
    }
}

struct Day {
    rows: Vec<Row>,
    idle: Vec<(i64, DateTime<Utc>, DateTime<Utc>)>,
    rules: Vec<CategoryRule>,
    evidence: Option<Vec<EvidenceMarker>>,
    session_end: Option<DateTime<Utc>>,
    allocations: Vec<Allocation>,
}

impl Day {
    fn new(rows: Vec<Row>) -> Self {
        Self {
            rows,
            idle: vec![],
            rules: vec![],
            evidence: Some(vec![]),
            session_end: None,
            allocations: vec![],
        }
    }

    fn review(&self) -> DayReview {
        self.run(|input| {
            let review = build_day_review(input);
            check_totals(&review);
            review
        })
    }

    fn run<R>(&self, f: impl FnOnce(&ReviewInput<'_>) -> R) -> R {
        let (activities, contexts) = inputs(&self.rows);
        let end = self
            .rows
            .iter()
            .map(|r| r.end)
            .chain(self.idle.iter().map(|i| i.2))
            .max()
            .expect("rows");
        let session_end = self.session_end.unwrap_or(end);
        let input = records(
            vec![session(
                1,
                "2026-12-08T09:00:00Z",
                Some(&session_end.to_rfc3339()),
                SessionStatus::Stopped,
            )],
            activities.clone(),
            self.idle
                .iter()
                .map(|(id, s, e)| {
                    idle(*id, 1, &s.to_rfc3339(), &e.to_rfc3339(), IdleReason::Locked)
                })
                .collect(),
        );
        let day = utc_day(DAY);
        let ledger = checked(day, &input, None, day.end);
        f(&ReviewInput {
            date: day.date,
            ledger: &ledger,
            activities: &activities,
            idle_periods: &input.idle_periods,
            contexts: &contexts,
            rules: &self.rules,
            evidence: self.evidence.as_deref(),
            allocations: &self.allocations,
        })
    }
}

/// Every observed instant is in exactly one place.
fn check_totals(review: &DayReview) {
    assert_eq!(
        review.totals.suggested_ms
            + review.totals.excluded_ms
            + review.totals.allocated_activity_ms,
        review.ledger.observed.activity_ms
    );
    assert_eq!(
        review.totals.idle_ms + review.totals.allocated_idle_ms,
        review.ledger.observed.idle_ms()
    );
    let members: i64 = review
        .suggestions
        .iter()
        .flat_map(|s| &s.members)
        .map(|m| m.duration_ms)
        .sum();
    assert_eq!(members, review.totals.suggested_ms);
    for s in &review.suggestions {
        assert_eq!(s.suggestion_id.len(), 64);
        assert_eq!(
            s.duration_ms,
            s.members.iter().map(|m| m.duration_ms).sum::<i64>()
        );
        let span = (s.end - s.start).num_milliseconds();
        let i = s.interleaved;
        assert_eq!(
            span,
            s.duration_ms + i.active_ms + i.idle_ms + i.unobserved_ms
        );
    }
}

fn project(review: &DayReview, p: i64) -> Vec<&Suggestion> {
    review
        .suggestions
        .iter()
        .filter(|s| {
            s.project
                == SuggestedProject::Resolved {
                    project: ProjectId(p),
                }
        })
        .collect()
}

fn ids(s: &Suggestion) -> Vec<i64> {
    s.members.iter().map(|m| m.activity_id.0).collect()
}

// ----- grouping -----------------------------------------------------------------------

#[test]
fn up_to_five_minutes_of_other_work_is_interleaved() {
    let day = Day::new(vec![
        row(1, 0, 10, "code", Ctx::Repo(1)),
        row(2, 10, 15, "slack", Ctx::None),
        row(3, 15, 25, "code", Ctx::Repo(1)),
        row(4, 25, 31, "slack", Ctx::None),
        row(5, 31, 40, "code", Ctx::Repo(1)),
    ])
    .review();
    let alpha = project(&day, 1);
    assert_eq!(alpha.len(), 2, "six minutes of other work splits");
    assert_eq!(ids(alpha[0]), vec![1, 3]);
    assert_eq!(alpha[0].interleaved.active_ms, 5 * MIN);
    assert_eq!(alpha[0].duration_ms, 20 * MIN, "only its own atoms count");
    assert_eq!(ids(alpha[1]), vec![5]);
    let slack: Vec<_> = day
        .suggestions
        .iter()
        .filter(|s| s.project == SuggestedProject::Unresolved)
        .collect();
    assert_eq!(
        slack.len(),
        2,
        "10 minutes of code between them is too much"
    );
    assert_eq!((ids(slack[0]), ids(slack[1])), (vec![2], vec![4]));
}

#[test]
fn idle_under_fifteen_minutes_is_interleaved_and_never_suggested() {
    let mut day = Day::new(vec![
        row(1, 0, 10, "code", Ctx::Repo(1)),
        row(2, 24, 30, "code", Ctx::Repo(1)),
        row(3, 45, 50, "code", Ctx::Repo(1)),
    ]);
    day.idle = vec![(1, t(10), t(24)), (2, t(30), t(45))];
    let review = day.review();
    let alpha = project(&review, 1);
    assert_eq!(alpha.len(), 2, "15 minutes of idle splits");
    assert_eq!(ids(alpha[0]), vec![1, 2]);
    assert_eq!(alpha[0].interleaved.idle_ms, 14 * MIN);
    assert_eq!(review.idle.len(), 2);
    assert_eq!(review.totals.idle_ms, 29 * MIN);
}

#[test]
fn a_long_unobserved_stretch_splits() {
    let day = Day::new(vec![
        row(1, 0, 10, "code", Ctx::Repo(1)),
        row(2, 11, 20, "code", Ctx::Repo(1)),
    ])
    .review();
    let alpha = project(&day, 1);
    assert_eq!(alpha.len(), 2, "a minute of sleep is unobserved");
}

#[test]
fn excluded_time_is_counted_but_never_suggested() {
    let day = Day::new(vec![
        row(1, 0, 10, "code", Ctx::Repo(1)),
        row(2, 10, 12, "x", Ctx::Excluded),
        row(3, 12, 20, "code", Ctx::Repo(1)),
    ])
    .review();
    assert_eq!(day.excluded.len(), 1);
    assert_eq!(day.totals.excluded_ms, 2 * MIN);
    assert_eq!(project(&day, 1).len(), 1);
    assert_eq!(project(&day, 1)[0].interleaved.active_ms, 2 * MIN);
    assert_eq!(day.suggestions.len(), 1);
}

#[test]
fn categories_from_rules_group_separately_and_conflicts_stay_undecided() {
    let mut day = Day::new(vec![
        row(1, 0, 10, "code", Ctx::Repo(1)),
        row(2, 10, 20, "zoom", Ctx::Repo(1)),
        row(3, 20, 30, "chrome", Ctx::None),
    ]);
    day.rules = vec![
        rule(1, "code", ActivityCategory::Development),
        rule(2, "zoom", ActivityCategory::MeetingDiscussion),
        rule(3, "chrome", ActivityCategory::ResearchDocumentation),
    ];
    day.rules.push(CategoryRule {
        id: CategoryRuleId(4),
        pattern: CategoryPattern::new(RuleMatchKind::TitleKeyword, "secret plan").expect("valid"),
        category: ActivityCategory::OtherWork,
        enabled: true,
        origin: RuleOrigin::User,
    });
    let review = day.review();
    let alpha = project(&review, 1);
    assert_eq!(alpha.len(), 2);
    // Every row's title also matches rule 4: each becomes a conflict.
    assert!(
        review
            .suggestions
            .iter()
            .all(|s| matches!(s.category, SuggestedCategory::Conflict { .. }))
    );
    assert!(
        review
            .suggestions
            .iter()
            .all(|s| s.confidence.category == Confidence::Unresolved)
    );
}

// ----- evidence -----------------------------------------------------------------------

#[test]
fn evidence_links_within_ten_minutes_of_the_same_project_only() {
    let mut day = Day::new(vec![
        row(1, 0, 10, "code", Ctx::Repo(1)),
        row(2, 30, 40, "code", Ctx::Repo(2)),
    ]);
    day.evidence = Some(vec![
        commit(1, t(15), Some(1)), // 5 min after: linked to project 1
        commit(2, t(21), Some(1)), // 11 min after: a marker only
        commit(3, t(35), Some(1)), // during project 2's atom, but project 1: not linked
        commit(4, t(35), None),    // no project: not linked
        EvidenceMarker {
            mine: false,
            ..commit(5, t(35), Some(2))
        }, // someone else's: never used, never shown
    ]);
    let review = day.review();
    let alpha = project(&review, 1)[0];
    let beta = project(&review, 2)[0];
    assert_eq!(alpha.evidence, vec![commit(1, t(15), Some(1)).uid]);
    assert!(beta.evidence.is_empty());
    assert!(beta.explanation.contains(&Explanation::NoDevEvents));
    assert_eq!(review.markers.len(), 4, "your four events, linked or not");
    let linked: Vec<_> = review
        .markers
        .iter()
        .filter(|m| !m.suggestion_ids.is_empty())
        .collect();
    assert_eq!(linked.len(), 1);
    assert_eq!(linked[0].suggestion_ids, vec![alpha.suggestion_id.clone()]);
}

#[test]
fn evidence_never_changes_membership_durations_or_ids() {
    let rows = vec![
        row(1, 0, 10, "code", Ctx::Repo(1)),
        row(2, 10, 14, "chrome", Ctx::Repo(1)),
        row(3, 14, 30, "code", Ctx::Repo(1)),
        row(4, 30, 33, "slack", Ctx::None),
        row(5, 33, 50, "code", Ctx::Keyword(1)),
    ];
    let mut without = Day::new(rows.clone());
    without.evidence = Some(vec![]);
    let mut with = Day::new(rows.clone());
    with.evidence = Some(vec![
        commit(1, t(5), Some(1)),
        review_marker(9, t(12), 1),
        commit(2, t(45), Some(1)),
    ]);
    let mut unavailable = Day::new(rows);
    unavailable.evidence = None;
    let shape = |r: &DayReview| {
        r.suggestions
            .iter()
            .map(|s| {
                (
                    s.suggestion_id.clone(),
                    ids(s),
                    s.duration_ms,
                    s.start,
                    s.end,
                )
            })
            .collect::<Vec<_>>()
    };
    let (a, b, c) = (without.review(), with.review(), unavailable.review());
    assert_eq!(shape(&a), shape(&b));
    assert_eq!(shape(&a), shape(&c));
    assert!(
        c.suggestions
            .iter()
            .all(|s| s.explanation.contains(&Explanation::EvidenceUnavailable))
    );
    assert!(!c.evidence_available);
    // Evidence only ever raises confidence.
    for (x, y) in a.suggestions.iter().zip(&b.suggestions) {
        assert!(y.confidence.project >= x.confidence.project);
        assert!(y.confidence.category >= x.confidence.category);
    }
}

#[test]
fn own_evidence_suggests_a_category_only_without_a_rule() {
    let mut day = Day::new(vec![row(1, 0, 10, "code", Ctx::Repo(1))]);
    day.evidence = Some(vec![commit(1, t(5), Some(1))]);
    let s = day.review().suggestions[0].clone();
    assert_eq!(
        s.category,
        SuggestedCategory::Suggested {
            category: ActivityCategory::Development
        }
    );
    assert_eq!(s.confidence.category, Confidence::Medium);

    // A rule of another category wins; the evidence is reported as disagreeing.
    day.rules = vec![rule(1, "code", ActivityCategory::ReviewTesting)];
    let s = day.review().suggestions[0].clone();
    assert_eq!(
        s.category,
        SuggestedCategory::Suggested {
            category: ActivityCategory::ReviewTesting
        }
    );
    assert_eq!(s.confidence.category, Confidence::Medium);
    assert!(
        s.explanation
            .iter()
            .any(|e| matches!(e, Explanation::EvidenceDisagrees { .. }))
    );

    // A commit and a review together point at two categories: none is chosen.
    day.rules.clear();
    day.evidence = Some(vec![commit(1, t(5), Some(1)), review_marker(2, t(6), 1)]);
    let s = day.review().suggestions[0].clone();
    assert_eq!(s.category, SuggestedCategory::Unclassified);
    assert_eq!(s.confidence.category, Confidence::Unresolved);
}

// ----- confidence and explanations ----------------------------------------------------

#[test]
fn project_confidence_follows_the_basis() {
    let cases: Vec<(Vec<Row>, Option<Vec<EvidenceMarker>>, Confidence)> = vec![
        (
            vec![row(1, 0, 10, "code", Ctx::Manual(1))],
            None,
            Confidence::SetByYou,
        ),
        (
            vec![row(1, 0, 10, "code", Ctx::Repo(1))],
            Some(vec![]),
            Confidence::Medium,
        ),
        (
            vec![row(1, 0, 10, "code", Ctx::Repo(1))],
            Some(vec![commit(1, t(5), Some(1))]),
            Confidence::High,
        ),
        (
            vec![
                row(1, 0, 5, "code", Ctx::Repo(1)),
                row(2, 5, 10, "code", Ctx::Repo(1)),
                row(3, 10, 15, "code", Ctx::Repo(1)),
            ],
            Some(vec![]),
            Confidence::High,
        ),
        (
            vec![row(1, 0, 10, "code", Ctx::Keyword(1))],
            Some(vec![]),
            Confidence::Medium,
        ),
        (
            vec![Row {
                id: 1,
                start: t(0),
                end: ts(40),
                process: "code",
                ctx: Ctx::Keyword(1),
            }],
            Some(vec![]),
            Confidence::Low,
        ),
        (
            vec![row(1, 0, 10, "code", Ctx::Ambiguous(vec![1, 2]))],
            Some(vec![]),
            Confidence::Unresolved,
        ),
    ];
    for (n, (rows, evidence, expected)) in cases.into_iter().enumerate() {
        let mut day = Day::new(rows);
        day.evidence = evidence;
        let review = day.review();
        assert_eq!(
            review.suggestions[0].confidence.project, expected,
            "case {n}"
        );
        let c = review.suggestions[0].confidence;
        assert_eq!(c.overall, c.project.min(c.category), "case {n}");
    }
}

#[test]
fn rapid_switching_caps_project_confidence_at_medium() {
    // Half a minute in the editor, half a minute in chat, for twenty minutes.
    let mut rows = Vec::new();
    for i in 0..40 {
        let ctx = if i % 2 == 0 { Ctx::Repo(1) } else { Ctx::None };
        rows.push(Row {
            id: i + 1,
            start: ts(i * 30),
            end: ts(i * 30 + 30),
            process: if i % 2 == 0 { "code" } else { "slack" },
            ctx,
        });
    }
    let review = Day::new(rows).review();
    let alpha = project(&review, 1);
    assert_eq!(alpha.len(), 1);
    assert!(alpha[0].fragmented);
    assert_eq!(alpha[0].confidence.project, Confidence::Medium);
    assert!(alpha[0].switches_per_hour > 30);
    assert!(
        alpha[0]
            .explanation
            .iter()
            .any(|e| matches!(e, Explanation::Fragmented { .. }))
    );
}

#[test]
fn explanations_never_contain_titles() {
    let mut day = Day::new(vec![
        row(1, 0, 10, "code", Ctx::Repo(1)),
        row(2, 10, 20, "notepad", Ctx::None),
        row(3, 20, 30, "notepad", Ctx::Ambiguous(vec![1, 2])),
        row(4, 30, 40, "notepad", Ctx::Keyword(1)),
    ]);
    day.rules = vec![rule(1, "notepad", ActivityCategory::PlanningCoordination)];
    day.evidence = Some(vec![commit(1, t(5), Some(1))]);
    let review = day.review();
    let json = serde_json::to_string(&review).expect("serializes");
    assert!(!json.contains("secret"), "no title text in the review");
    assert!(!json.contains("Notepad"));
    let unresolved = review
        .suggestions
        .iter()
        .find(|s| s.project == SuggestedProject::Unresolved)
        .expect("unresolved");
    assert!(
        unresolved
            .explanation
            .contains(&Explanation::UnresolvedProject {
                reason: UnresolvedCode::NoMatch,
                repository: None,
                atoms: 1
            })
    );
}

#[test]
fn explanations_serialize_as_codes() {
    let mut day = Day::new(vec![row(1, 0, 10, "code", Ctx::Repo(1))]);
    day.rules = vec![rule(7, "code", ActivityCategory::Development)];
    day.evidence = Some(vec![commit(1, t(5), Some(1))]);
    let s = &day.review().suggestions[0];
    let json = serde_json::to_value(&s.explanation).expect("serializes");
    assert_eq!(json[0]["code"], "repositoryInTitle");
    assert_eq!(json[0]["atoms"], 1);
    assert_eq!(json[1]["code"], "categoryRule");
    assert_eq!(json[1]["ruleId"], 7);
    assert_eq!(json[1]["matchKind"], "process_name");
    assert_eq!(json[2]["code"], "evidenceLinked");
    assert_eq!(json[2]["kind"], "commit");
    assert_eq!(s.confidence.overall, Confidence::High);
    let c = serde_json::to_value(s.confidence).expect("serializes");
    assert_eq!(c["overall"], "high");
}

#[test]
fn the_running_session_is_flagged() {
    let day = utc_day(DAY);
    let mut running = session(1, "2026-12-08T09:00:00Z", None, SessionStatus::Active);
    running.last_heartbeat_at = t(10);
    let (activities, contexts) = inputs(&[row(1, 0, 10, "code", Ctx::Repo(1))]);
    let input = records(vec![running], activities.clone(), vec![]);
    let ledger = checked(day, &input, None, t(10));
    let review = build_day_review(&ReviewInput {
        date: day.date,
        ledger: &ledger,
        activities: &activities,
        idle_periods: &[],
        contexts: &contexts,
        rules: &[],
        evidence: Some(&[]),
        allocations: &[],
    });
    assert!(review.suggestions[0].open_session);
    assert!(
        review.suggestions[0]
            .explanation
            .contains(&Explanation::OpenSession)
    );
}

// ----- determinism --------------------------------------------------------------------

#[test]
fn input_order_never_changes_the_review() {
    let mut rng = Lcg::new(0x9303);
    for _ in 0..50 {
        let mut rows = Vec::new();
        let mut cursor = 0;
        for id in 1..=30 {
            let len = rng.range(1, 8);
            let ctx = match rng.range(0, 5) {
                0 => Ctx::Repo(1),
                1 => Ctx::Repo(2),
                2 => Ctx::Keyword(1),
                3 => Ctx::None,
                _ => Ctx::Ambiguous(vec![1, 2]),
            };
            rows.push(row(
                id,
                cursor,
                cursor + len,
                ["code", "chrome", "zoom"][id as usize % 3],
                ctx,
            ));
            cursor += len;
        }
        let evidence: Vec<EvidenceMarker> = (0..10u8)
            .map(|n| commit(n, t(rng.range(0, cursor)), Some(rng.range(1, 3))))
            .collect();
        let mut day = Day::new(rows.clone());
        day.rules = vec![rule(1, "zoom", ActivityCategory::MeetingDiscussion)];
        day.evidence = Some(evidence.clone());
        let expected = day.review();

        rng.shuffle(&mut day.rows);
        let mut shuffled = evidence;
        rng.shuffle(&mut shuffled);
        day.evidence = Some(shuffled);
        day.rules.reverse();
        assert_eq!(day.review(), expected);
    }
}

#[test]
fn ids_depend_on_members() {
    let a = Day::new(vec![row(1, 0, 10, "code", Ctx::Repo(1))]).review();
    let b = Day::new(vec![row(1, 0, 11, "code", Ctx::Repo(1))]).review();
    let c = Day::new(vec![row(1, 0, 10, "code", Ctx::Repo(2))]).review();
    let id = |r: &DayReview| r.suggestions[0].suggestion_id.clone();
    assert_ne!(id(&a), id(&b));
    assert_ne!(id(&a), id(&c));
    assert_eq!(
        id(&a),
        id(&Day::new(vec![row(1, 0, 10, "code", Ctx::Repo(1))]).review())
    );
}

#[test]
fn random_days_account_for_every_observed_instant() {
    let mut rng = Lcg::new(0x9_3_0_3);
    for round in 0..100 {
        let day = utc_day(DAY);
        let shape = Shape {
            cross_session_overlap: if round % 2 == 0 { 0 } else { 30 },
            ..Shape::CLEAN
        };
        let input = random_day(&mut rng, day, shape);
        let contexts: Vec<WindowContext> = input
            .activities
            .iter()
            .map(|a| WindowContext {
                activity: a.id,
                repository: None,
                hits: vec![],
                resolution: if a.id.0 % 3 == 0 {
                    ContextResolution::Unresolved {
                        reason: UnresolvedReason::NoMatch,
                    }
                } else {
                    resolved(
                        a.id.0 % 2,
                        ContextBasis::Repository {
                            repository: repo(),
                            matched: "x".to_owned(),
                        },
                    )
                },
            })
            .collect();
        let ledger = ledger(day, &input);
        let review = build_day_review(&ReviewInput {
            date: day.date,
            ledger: &ledger,
            activities: &input.activities,
            idle_periods: &input.idle_periods,
            contexts: &contexts,
            rules: &[],
            evidence: Some(&[]),
            allocations: &[],
        });
        check_totals(&review);
    }
}

#[test]
#[ignore = "timing; run with --release -- --ignored"]
fn five_thousand_activities_are_reviewed_quickly() {
    let rows: Vec<Row> = (0..5_000)
        .map(|i| Row {
            id: i + 1,
            start: ts(i * 10),
            end: ts(i * 10 + 10),
            process: "code",
            ctx: match i % 4 {
                0 => Ctx::Repo(1),
                1 => Ctx::Repo(2),
                2 => Ctx::None,
                _ => Ctx::Keyword(1),
            },
        })
        .collect();
    let mut day = Day::new(rows);
    day.evidence = Some(
        (0..200u8)
            .map(|n| commit(n, ts(i64::from(n) * 250), Some(1)))
            .collect(),
    );
    let started = std::time::Instant::now();
    let review = day.review();
    let elapsed = started.elapsed();
    println!(
        "5,000 activities: {} suggestions in {elapsed:?} (ledger and review)",
        review.suggestions.len()
    );
    assert!(elapsed.as_millis() < 200);
}

#[test]
fn evidence_uids_are_opaque_text() {
    let uid: &EvidenceUid = &commit(1, t(0), None).uid;
    assert!(uid.as_str().starts_with("git:commit:"));
}

// ----- your decisions (Stage 9.4) -----------------------------------------------------

fn slice(id: i64, from: i64, to: i64) -> Slice {
    Slice {
        source: RowRef::Activity(ActivityId(id)),
        start: t(from),
        end: t(to),
    }
}

fn decision(id: i64, status: AllocationStatus, slices: Vec<Slice>) -> Allocation {
    Allocation {
        id: AllocationId(id),
        local_date: DAY.parse().expect("date"),
        time_zone: "UTC".to_owned(),
        utc_offset_minutes: 0,
        project: Some(ProjectId(1)),
        category: Some(ActivityCategory::Development),
        note: None,
        status,
        origin: AllocationOrigin::Manual,
        suggestion_id: None,
        slices,
        unobserved: None,
        evidence: vec![],
        basis: AllocationBasis::default(),
        engine_version: 1,
        created_at: t(0),
        updated_at: t(0),
        approved_at: (status == AllocationStatus::Approved).then(|| t(0)),
    }
}

#[test]
fn allocated_time_is_never_suggested_and_every_instant_is_counted_once() {
    let mut day = Day::new(vec![
        row(1, 0, 10, "code", Ctx::Repo(1)),
        row(2, 10, 20, "code", Ctx::Repo(1)),
    ]);
    day.idle = vec![(9, t(20), t(30))];
    day.session_end = Some(t(30));
    let mut idle_slice = slice(0, 22, 25);
    idle_slice.source = RowRef::Idle(worklog_core::IdlePeriodId(9));
    day.allocations = vec![
        decision(1, AllocationStatus::Draft, vec![slice(1, 0, 4)]),
        decision(
            2,
            AllocationStatus::Approved,
            vec![slice(2, 15, 20), idle_slice],
        ),
    ];
    let review = day.review();
    assert_eq!(review.totals.allocated_activity_ms, 9 * MIN);
    assert_eq!(review.totals.allocated_idle_ms, 3 * MIN);
    assert_eq!(review.totals.suggested_ms, 11 * MIN);
    assert_eq!(review.suggestions.len(), 1);
    let s = &review.suggestions[0];
    assert_eq!((s.start, s.end), (t(4), t(15)));
    assert_eq!(
        s.interleaved.active_ms, 0,
        "allocated time is not interleaved work"
    );
    let idle: Vec<_> = review.idle.iter().map(|i| (i.start, i.end)).collect();
    assert_eq!(idle, vec![(t(20), t(22)), (t(25), t(30))]);
    assert_eq!(review.allocations.len(), 2);
}

#[test]
fn a_rejected_decision_frees_its_time_and_marks_its_suggestion() {
    let day = Day::new(vec![row(1, 0, 10, "code", Ctx::Repo(1))]);
    let first = day.review();
    let id = first.suggestions[0].suggestion_id.clone();
    assert!(!first.suggestions[0].rejected);
    let mut rejected = decision(1, AllocationStatus::Rejected, vec![slice(1, 0, 10)]);
    rejected.origin = AllocationOrigin::Suggestion;
    rejected.suggestion_id = Some(id.clone());
    let mut day = day;
    day.allocations = vec![rejected];
    let review = day.review();
    assert_eq!(review.totals.allocated_activity_ms, 0);
    assert_eq!(review.suggestions[0].suggestion_id, id);
    assert!(review.suggestions[0].rejected);
}

#[test]
fn unobserved_time_is_reported_apart_from_observed_time() {
    let mut day = Day::new(vec![row(1, 0, 10, "code", Ctx::Repo(1))]);
    let mut manual = decision(1, AllocationStatus::Draft, vec![]);
    manual.origin = AllocationOrigin::UnobservedManual;
    manual.unobserved = Some(worklog_correlation::UnobservedRange {
        start: t(60),
        end: t(90),
    });
    let mut rejected = manual.clone();
    rejected.id = AllocationId(2);
    rejected.status = AllocationStatus::Rejected;
    day.allocations = vec![manual, rejected];
    let review = day.review();
    assert_eq!(review.totals.unobserved_manual_ms, 30 * MIN);
    assert_eq!(
        review.totals.suggested_ms,
        10 * MIN,
        "observed time is unchanged"
    );
    assert_eq!(review.ledger.observed.activity_ms, 10 * MIN);
}

#[test]
fn a_decision_never_changes_but_shows_what_changed_since() {
    let mut day = Day::new(vec![
        row(1, 0, 10, "code", Ctx::Repo(1)),
        row(2, 10, 20, "code", Ctx::Repo(1)),
    ]);
    day.evidence = Some(vec![commit(1, t(12), Some(1))]);
    let slices = vec![slice(1, 0, 10), slice(2, 10, 20)];
    let mut stored = decision(1, AllocationStatus::Approved, slices.clone());
    day.run(|input| {
        let reader = SliceReader::new(input);
        stored.basis = reader.basis(&slices);
        stored.evidence = reader.evidence_of(&slices);
        assert!(reader.changes(&stored).is_empty(), "nothing changed yet");
    });
    assert_eq!(stored.evidence.len(), 1);
    assert!(matches!(
        stored.basis.slices[0].reading,
        SliceReading::Activity { .. }
    ));

    // The window now points elsewhere, row 2 is gone, the commit is no longer yours.
    day.rows = vec![row(1, 0, 10, "code", Ctx::Repo(2))];
    day.evidence = Some(vec![]);
    day.allocations = vec![stored.clone()];
    let review = day.review();
    let view = &review.allocations[0];
    assert_eq!(view.allocation, stored, "the decision itself is unchanged");
    assert!(view.orphaned);
    assert!(view.changes.contains(&AllocationChange::SliceMissing {
        slice: slice(2, 10, 20)
    }));
    assert!(view.changes.iter().any(|c| matches!(
        c,
        AllocationChange::ProjectChanged { after: SuggestedProject::Resolved { project }, .. }
            if *project == ProjectId(2)
    )));
    assert!(
        view.changes
            .iter()
            .any(|c| matches!(c, AllocationChange::EvidenceMissing { .. }))
    );
    assert_eq!(review.totals.allocated_activity_ms, 10 * MIN);

    day.evidence = None;
    day.allocations = vec![stored];
    let review = day.review();
    assert!(
        review.allocations[0]
            .changes
            .contains(&AllocationChange::EvidenceUnavailable)
    );
}

#[test]
fn a_slice_the_row_no_longer_contains_is_flagged() {
    let mut day = Day::new(vec![row(1, 0, 5, "code", Ctx::Repo(1))]);
    day.allocations = vec![decision(1, AllocationStatus::Draft, vec![slice(1, 0, 10)])];
    let review = day.review();
    assert!(review.allocations[0].orphaned);
    assert_eq!(
        review.allocations[0].changes,
        vec![AllocationChange::SliceOutsideRow {
            slice: slice(1, 0, 10)
        }]
    );
}

#[test]
fn slices_split_at_a_time_and_bases_follow_them() {
    let slices = vec![slice(1, 0, 10), slice(2, 10, 20)];
    let (before, after) = worklog_correlation::split_slices_at(&slices, t(5));
    assert_eq!(before, vec![slice(1, 0, 5)]);
    assert_eq!(after, vec![slice(1, 5, 10), slice(2, 10, 20)]);
    let day = Day::new(vec![
        row(1, 0, 10, "code", Ctx::Repo(1)),
        row(2, 10, 20, "code", Ctx::None),
    ]);
    let basis = day.run(|input| SliceReader::new(input).basis(&slices));
    let part = basis.restricted_to(&after);
    assert_eq!(part.slices.len(), 2);
    assert_eq!(part.slices[0].reading, basis.slices[0].reading);
    assert_eq!(part.slices[1].reading, basis.slices[1].reading);
    let unknown = basis.restricted_to(&[slice(3, 0, 1)]);
    assert_eq!(unknown.slices[0].reading, SliceReading::Missing);
}

#[test]
fn shapes_are_validated() {
    use worklog_correlation::{UnobservedRange, validate_shape};
    assert!(validate_shape(&[], None, None).is_err());
    assert!(validate_shape(&[slice(1, 0, 5), slice(1, 4, 8)], None, None).is_err());
    assert!(validate_shape(&[slice(1, 0, 5), slice(1, 5, 8)], None, None).is_ok());
    assert!(validate_shape(&[slice(1, 5, 5)], None, None).is_err());
    let range = UnobservedRange {
        start: t(0),
        end: t(1),
    };
    assert!(validate_shape(&[slice(1, 0, 5)], Some(range), None).is_err());
    assert!(validate_shape(&[], Some(range), None).is_ok());
    let long = "x".repeat(2001);
    assert!(validate_shape(&[], Some(range), Some(&long)).is_err());
}

#[test]
fn decisions_round_trip_through_json() {
    let mut stored = decision(1, AllocationStatus::Draft, vec![slice(1, 0, 10)]);
    let day = Day::new(vec![row(1, 0, 10, "code", Ctx::Ambiguous(vec![1, 2]))]);
    stored.basis = day.run(|input| SliceReader::new(input).basis(&stored.slices));
    let json = serde_json::to_string(&stored).expect("serializes");
    assert!(!json.contains("secret-plan"), "no window title is stored");
    let back: Allocation = serde_json::from_str(&json).expect("deserializes");
    assert_eq!(back, stored);
}
