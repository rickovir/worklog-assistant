//! Your approved entries in the export (schema 1.1, ADR-0019).
#![expect(clippy::unwrap_used, reason = "tests")]

use std::collections::HashMap;

use chrono::{DateTime, FixedOffset, NaiveDate, TimeDelta, Utc};
use serde_json::Value;
use worklog_core::{
    Activity, ActivityDetails, ActivityId, DayRecords, IdlePeriod, IdlePeriodId, IdleReason,
    PrivacyPolicy, SessionId, SessionStatus, TitleState, TrackingSession,
};
use worklog_correlation::{
    ActivityCategory, Allocation, AllocationBasis, AllocationChange, AllocationId,
    AllocationOrigin, AllocationStatus, RowRef, Slice, SuggestedProject, UnobservedRange,
};
use worklog_evidence::{EvidenceKind, EvidenceUid, ProjectId};
use worklog_exporter::{
    DateRange, EntryInput, ExportOptions, ProjectInfo, build_export, build_export_with_entries,
    to_json, v1,
};

const MIN: i64 = 60_000;

fn utc(s: &str) -> DateTime<Utc> {
    s.parse().unwrap()
}

fn date(s: &str) -> NaiveDate {
    s.parse().unwrap()
}

fn tz() -> FixedOffset {
    FixedOffset::east_opt(7 * 3600).unwrap()
}

fn uid(text: &str) -> EvidenceUid {
    serde_json::from_value(Value::String(text.into())).unwrap()
}

fn options() -> ExportOptions {
    ExportOptions {
        time_zone_name: Some("Asia/Bangkok".into()),
        gap_threshold: TimeDelta::seconds(10),
        generated_at: utc("2026-12-07T12:05:31.204Z"),
        generator_version: "0.1.0".into(),
    }
}

fn details(name: &str, title: &str) -> ActivityDetails {
    ActivityDetails {
        pid: Some(4242),
        process_name: Some(name.into()),
        executable_path: Some(format!(r"C:\Users\someone\Apps\{name}")),
        window_title: Some(title.into()),
        title_state: TitleState::Full,
    }
}

/// One session (7) on 2026-12-07 (UTC+07:00) with three activities and one idle period,
/// and a row (id 99) of another session that is not in the snapshot.
fn records() -> DayRecords {
    let activity = |id, start, end, name, title| Activity {
        id: ActivityId(id),
        session_id: SessionId(7),
        started_at: utc(start),
        ended_at: utc(end),
        details: details(name, title),
    };
    DayRecords {
        sessions: vec![TrackingSession {
            id: SessionId(7),
            started_at: utc("2026-12-07T02:00:00Z"),
            ended_at: Some(utc("2026-12-07T03:00:00Z")),
            last_heartbeat_at: utc("2026-12-07T03:00:00Z"),
            status: SessionStatus::Stopped,
        }],
        activities: vec![
            activity(
                1,
                "2026-12-07T02:00:00Z",
                "2026-12-07T02:20:00Z",
                "Code.exe",
                "secret-client-repo - Visual Studio Code",
            ),
            activity(
                2,
                "2026-12-07T02:20:00Z",
                "2026-12-07T02:30:00Z",
                "chrome.exe",
                "Payroll dashboard",
            ),
            activity(
                3,
                "2026-12-07T02:40:00Z",
                "2026-12-07T03:00:00Z",
                "Teams.exe",
                "Call with Client Zeta",
            ),
        ],
        idle_periods: vec![IdlePeriod {
            id: IdlePeriodId(5),
            session_id: SessionId(7),
            started_at: utc("2026-12-07T02:30:00Z"),
            ended_at: utc("2026-12-07T02:40:00Z"),
            reason: IdleReason::Locked,
        }],
    }
}

fn slice(source: RowRef, start: &str, end: &str) -> Slice {
    Slice {
        source,
        start: utc(start),
        end: utc(end),
    }
}

fn allocation(id: i64, day: &str, status: AllocationStatus) -> Allocation {
    Allocation {
        id: AllocationId(id),
        local_date: date(day),
        time_zone: "Asia/Bangkok".into(),
        utc_offset_minutes: 420,
        project: None,
        category: None,
        note: None,
        status,
        origin: AllocationOrigin::Manual,
        suggestion_id: None,
        slices: Vec::new(),
        unobserved: None,
        evidence: Vec::new(),
        basis: AllocationBasis::default(),
        engine_version: 1,
        created_at: utc("2026-12-07T10:00:00Z"),
        updated_at: utc("2026-12-07T11:00:00Z"),
        approved_at: (status == AllocationStatus::Approved).then(|| utc("2026-12-07T11:00:00Z")),
    }
}

/// Approved: coding (activities 1 and 2, adjacent), a meeting during the lock (idle 5)
/// plus activity 3, time added that was not observed, and an entry whose row is gone.
/// Also a draft, a rejected entry, and an approved entry of a date outside the range.
fn input() -> EntryInput {
    let mut coding = allocation(10, "2026-12-07", AllocationStatus::Approved);
    coding.project = Some(ProjectId(3));
    coding.category = Some(ActivityCategory::Development);
    coding.note = Some("Export contract tests".into());
    coding.origin = AllocationOrigin::Suggestion;
    coding.suggestion_id = Some("a".repeat(64));
    coding.slices = vec![
        // Out of order on purpose.
        slice(
            RowRef::Activity(ActivityId(2)),
            "2026-12-07T02:20:00Z",
            "2026-12-07T02:25:00Z",
        ),
        slice(
            RowRef::Activity(ActivityId(1)),
            "2026-12-07T02:00:00Z",
            "2026-12-07T02:20:00Z",
        ),
    ];
    coding.evidence = vec![
        uid("git:commit:0123456789abcdef0123456789abcdef01234567"),
        uid("git:commit:fedcba9876543210fedcba9876543210fedcba98"),
        uid("gitlab:gitlab.internal.example:merge_request:42"),
        uid("github:review:77"),
    ];

    let mut meeting = allocation(11, "2026-12-07", AllocationStatus::Approved);
    meeting.category = Some(ActivityCategory::MeetingDiscussion);
    meeting.origin = AllocationOrigin::SuggestionEdited;
    meeting.slices = vec![
        slice(
            RowRef::Idle(IdlePeriodId(5)),
            "2026-12-07T02:30:00Z",
            "2026-12-07T02:40:00Z",
        ),
        slice(
            RowRef::Activity(ActivityId(3)),
            "2026-12-07T02:40:00Z",
            "2026-12-07T03:00:00Z",
        ),
    ];

    let mut added = allocation(12, "2026-12-07", AllocationStatus::Approved);
    added.origin = AllocationOrigin::UnobservedManual;
    added.project = Some(ProjectId(4));
    added.unobserved = Some(UnobservedRange {
        start: utc("2026-12-07T05:00:00Z"),
        end: utc("2026-12-07T05:30:00Z"),
    });

    let mut orphaned = allocation(13, "2026-12-07", AllocationStatus::Approved);
    orphaned.category = Some(ActivityCategory::Unclassified);
    orphaned.slices = vec![slice(
        RowRef::Activity(ActivityId(99)),
        "2026-12-07T01:00:00Z",
        "2026-12-07T01:10:00Z",
    )];

    let mut draft = allocation(14, "2026-12-07", AllocationStatus::Draft);
    draft.project = Some(ProjectId(5));
    let mut rejected = allocation(15, "2026-12-07", AllocationStatus::Rejected);
    rejected.project = Some(ProjectId(6));
    let mut other_day = allocation(16, "2026-12-08", AllocationStatus::Approved);
    other_day.project = Some(ProjectId(7));
    other_day.unobserved = Some(UnobservedRange {
        start: utc("2026-12-08T05:00:00Z"),
        end: utc("2026-12-08T05:30:00Z"),
    });

    let s = coding.slices[0];
    let changes = HashMap::from([
        (
            AllocationId(13),
            vec![
                AllocationChange::SliceMissing {
                    slice: orphaned.slices[0],
                },
                AllocationChange::EvidenceUnavailable,
                AllocationChange::SliceMissing {
                    slice: orphaned.slices[0],
                },
            ],
        ),
        (
            AllocationId(10),
            vec![AllocationChange::ProjectChanged {
                slice: s,
                before: SuggestedProject::Unresolved,
                after: SuggestedProject::Unresolved,
            }],
        ),
    ]);
    let evidence_kinds = HashMap::from([
        (
            uid("git:commit:0123456789abcdef0123456789abcdef01234567"),
            EvidenceKind::Commit,
        ),
        (
            uid("git:commit:fedcba9876543210fedcba9876543210fedcba98"),
            EvidenceKind::Commit,
        ),
        (uid("github:review:77"), EvidenceKind::Review),
    ]);
    let project = |id, name: &str, archived| ProjectInfo {
        id: ProjectId(id),
        name: name.into(),
        archived,
    };
    EntryInput {
        allocations: vec![other_day, rejected, draft, orphaned, added, meeting, coding],
        changes,
        evidence_kinds,
        projects: vec![
            project(7, "Other day", false),
            project(6, "Rejected only", false),
            project(5, "Draft only", false),
            project(4, "Legacy", true),
            project(3, "Worklog Assistant", false),
        ],
    }
}

fn export(input: &EntryInput) -> v1::ExportDocument {
    let days = DateRange::single(date("2026-12-07"))
        .resolve(&tz())
        .unwrap();
    build_export_with_entries(
        &days,
        &tz(),
        &records(),
        &PrivacyPolicy::default(),
        &options(),
        input,
    )
}

fn day_entries(doc: &v1::ExportDocument) -> &v1::DayEntries {
    doc.days[0].entries.as_ref().unwrap()
}

#[test]
fn only_approved_entries_of_the_day_are_exported_in_start_order() {
    let doc = export(&input());
    assert_eq!(doc.schema_version, "1.1");
    let ids: Vec<i64> = day_entries(&doc).approved.iter().map(|e| e.id).collect();
    // Orphaned 01:00, coding 02:00, meeting 02:30, added 05:00. No draft (14), rejected
    // (15) or other day (16).
    assert_eq!(ids, [13, 10, 11, 12]);
}

#[test]
fn adjacent_slices_are_joined_and_sessions_looked_up() {
    let doc = export(&input());
    let coding = &day_entries(&doc).approved[1];
    assert_eq!(coding.kind, v1::EntryKind::Observed);
    assert_eq!(coding.origin, v1::EntryOrigin::Suggestion);
    assert_eq!(coding.project_id, Some(3));
    assert_eq!(coding.category, Some(v1::Category::Development));
    assert_eq!(coding.note.as_deref(), Some("Export contract tests"));
    assert_eq!(
        coding.ranges,
        [v1::EntryRange {
            range_type: v1::RangeType::Activity,
            session_id: Some(7),
            start: utc("2026-12-07T02:00:00Z"),
            end: utc("2026-12-07T02:25:00Z"),
            duration_ms: 25 * MIN,
        }]
    );
    assert_eq!(
        (
            coding.observed_active_ms,
            coding.observed_idle_ms,
            coding.unobserved_ms
        ),
        (25 * MIN, 0, 0)
    );

    // Idle then activity: touching, but of different types, so not joined.
    let meeting = &day_entries(&doc).approved[2];
    let types: Vec<v1::RangeType> = meeting.ranges.iter().map(|r| r.range_type).collect();
    assert_eq!(types, [v1::RangeType::Idle, v1::RangeType::Activity]);
    assert_eq!(
        (
            meeting.observed_active_ms,
            meeting.observed_idle_ms,
            meeting.unobserved_ms
        ),
        (20 * MIN, 10 * MIN, 0)
    );

    // A row no longer in the snapshot has no session.
    let orphaned = &day_entries(&doc).approved[0];
    assert_eq!(orphaned.ranges[0].session_id, None);
    assert_eq!(orphaned.category, Some(v1::Category::Unclassified));
}

#[test]
fn unobserved_time_is_kept_apart_from_observed_time() {
    let input = input();
    let doc = export(&input);
    let added = &day_entries(&doc).approved[3];
    assert_eq!(added.kind, v1::EntryKind::Unobserved);
    assert_eq!(added.origin, v1::EntryOrigin::UnobservedManual);
    assert_eq!(
        (
            added.observed_active_ms,
            added.observed_idle_ms,
            added.unobserved_ms
        ),
        (0, 0, 30 * MIN)
    );
    assert_eq!(added.ranges.len(), 1);
    assert_eq!(added.ranges[0].range_type, v1::RangeType::Unobserved);
    assert_eq!(added.ranges[0].session_id, None);

    // The observed totals are exactly those of a 1.0 export.
    let plain = build_export(
        &DateRange::single(date("2026-12-07"))
            .resolve(&tz())
            .unwrap(),
        &tz(),
        &records(),
        &PrivacyPolicy::default(),
        &options(),
    );
    assert_eq!(doc.days[0].summary, plain.days[0].summary);
    assert_eq!(doc.summary.tracked_ms, plain.summary.tracked_ms);
    assert_eq!(doc.summary.active_ms, plain.summary.active_ms);
}

#[test]
fn every_entry_total_is_the_sum_of_its_ranges_and_summaries_sum_entries() {
    let doc = export(&input());
    let entries = day_entries(&doc);
    let mut expected = v1::EntriesSummary {
        draft_count: 1,
        ..v1::EntriesSummary::default()
    };
    for e in &entries.approved {
        let total: i64 = e.ranges.iter().map(|r| r.duration_ms).sum();
        assert_eq!(
            total,
            e.observed_active_ms + e.observed_idle_ms + e.unobserved_ms
        );
        for r in &e.ranges {
            assert_eq!(r.duration_ms, (r.end - r.start).num_milliseconds());
        }
        assert_eq!(e.unobserved_ms > 0, e.kind == v1::EntryKind::Unobserved);
        expected.approved_count += 1;
        expected.observed_active_ms += e.observed_active_ms;
        expected.observed_idle_ms += e.observed_idle_ms;
        expected.unobserved_ms += e.unobserved_ms;
        expected.changed_count += u32::from(!e.changes.is_empty());
    }
    assert_eq!(entries.summary, expected);
    assert_eq!(
        entries.summary,
        v1::EntriesSummary {
            approved_count: 4,
            observed_active_ms: 55 * MIN,
            observed_idle_ms: 10 * MIN,
            unobserved_ms: 30 * MIN,
            draft_count: 1,
            changed_count: 2,
        }
    );
    assert_eq!(doc.summary.entries, Some(expected));
}

#[test]
fn change_codes_appear_once_each_in_a_fixed_order() {
    let doc = export(&input());
    let orphaned = &day_entries(&doc).approved[0];
    assert_eq!(
        orphaned.changes,
        [
            v1::ChangeCode::SliceMissing,
            v1::ChangeCode::EvidenceUnavailable
        ]
    );
    let coding = &day_entries(&doc).approved[1];
    assert_eq!(coding.changes, [v1::ChangeCode::ProjectChanged]);
    assert!(day_entries(&doc).approved[2].changes.is_empty());
}

#[test]
fn evidence_is_counted_per_kind_without_uids() {
    let doc = export(&input());
    let coding = &day_entries(&doc).approved[1];
    let counts: Vec<(&str, u32)> = coding
        .evidence
        .iter()
        .map(|(k, v)| (k.as_str(), *v))
        .collect();
    assert_eq!(counts, [("commit", 2), ("review", 1), ("unknown", 1)]);
    assert!(day_entries(&doc).approved[2].evidence.is_empty());

    let text = String::from_utf8(to_json(&doc).unwrap()).unwrap();
    for leaked in [
        "0123456789abcdef",
        "gitlab.internal.example",
        "github:review",
    ] {
        assert!(!text.contains(leaked), "{leaked} leaked");
    }
}

#[test]
fn only_projects_of_exported_entries_are_listed() {
    let doc = export(&input());
    assert_eq!(
        doc.projects.unwrap(),
        [
            v1::Project {
                id: 3,
                name: "Worklog Assistant".into(),
                archived: false
            },
            v1::Project {
                id: 4,
                name: "Legacy".into(),
                archived: true
            },
        ]
    );
}

#[test]
fn an_entry_stays_under_its_local_date_even_outside_the_day_window() {
    // Decided under another time zone: its ranges lie before this day's window.
    let mut input = EntryInput::default();
    let mut moved = allocation(20, "2026-12-07", AllocationStatus::Approved);
    moved.category = Some(ActivityCategory::OtherWork);
    moved.unobserved = Some(UnobservedRange {
        start: utc("2026-12-06T10:00:00Z"),
        end: utc("2026-12-06T10:30:00Z"),
    });
    input.allocations.push(moved);
    let doc = export(&input);
    assert!(doc.days[0].start > utc("2026-12-06T10:30:00Z"));
    assert_eq!(day_entries(&doc).approved[0].id, 20);
}

#[test]
fn no_entries_still_says_so_explicitly() {
    let doc = export(&EntryInput::default());
    assert_eq!(doc.schema_version, "1.1");
    assert_eq!(doc.projects, Some(Vec::new()));
    assert_eq!(doc.summary.entries, Some(v1::EntriesSummary::default()));
    let json: Value = serde_json::from_slice(&to_json(&doc).unwrap()).unwrap();
    assert_eq!(json["days"][0]["entries"]["approved"], Value::Array(vec![]));
    assert_eq!(json["summary"]["entries"]["approvedCount"], 0);
}

#[test]
fn a_1_0_document_has_none_of_the_new_keys() {
    let plain = build_export(
        &DateRange::single(date("2026-12-07"))
            .resolve(&tz())
            .unwrap(),
        &tz(),
        &records(),
        &PrivacyPolicy::default(),
        &options(),
    );
    assert_eq!(plain.schema_version, "1.0");
    let text = String::from_utf8(to_json(&plain).unwrap()).unwrap();
    for key in ["\"entries\"", "\"projects\"", "\"approved\""] {
        assert!(!text.contains(key), "{key} in a 1.0 document");
    }
    // A 1.0 file still reads into the current types.
    let back: v1::ExportDocument = serde_json::from_str(&text).unwrap();
    assert_eq!(back, plain);
}

#[test]
fn a_1_1_document_round_trips_and_uses_the_contract_formats() {
    let doc = export(&input());
    let bytes = to_json(&doc).unwrap();
    let back: v1::ExportDocument = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(back, doc);

    let json: Value = serde_json::from_slice(&bytes).unwrap();
    let entry = &json["days"][0]["entries"]["approved"][1];
    assert_eq!(entry["kind"], "observed");
    assert_eq!(entry["origin"], "suggestion");
    assert_eq!(entry["category"], "development");
    assert_eq!(entry["approvedAt"], "2026-12-07T11:00:00.000Z");
    assert_eq!(entry["ranges"][0]["type"], "activity");
    assert_eq!(entry["ranges"][0]["start"], "2026-12-07T02:00:00.000Z");
    assert_eq!(entry["changes"][0], "projectChanged");
    assert_eq!(
        json["days"][0]["entries"]["approved"][0]["changes"][0],
        "sliceMissing"
    );
}

#[test]
fn entries_carry_no_titles_process_names_or_paths() {
    let text = String::from_utf8(to_json(&export(&input())).unwrap()).unwrap();
    let json: Value = serde_json::from_str(&text).unwrap();
    let entries = serde_json::to_string(&json["days"][0]["entries"]).unwrap();
    for leaked in [
        "secret-client-repo",
        "Payroll",
        "Client Zeta",
        "Code.exe",
        "chrome.exe",
        "Teams.exe",
        "AppData",
        "someone",
        "4242",
        "Asia/Bangkok",
    ] {
        assert!(!entries.contains(leaked), "{leaked} in entries");
    }
    assert!(!text.contains("4242"), "pid leaked");
}

/// A small deterministic generator, so the property test needs no extra dependency.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self, below: i64) -> i64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        i64::try_from((self.0 >> 33) % u64::try_from(below).unwrap()).unwrap()
    }
}

#[test]
fn the_1_0_part_is_unchanged_by_entries_on_random_days() {
    let tz = tz();
    for seed in 0..200 {
        let mut rng = Lcg(seed);
        let day_count = 1 + rng.next(3);
        let first = date("2026-12-05");
        let last = first + TimeDelta::days(day_count - 1);
        let days = DateRange::new(first, last).unwrap().resolve(&tz).unwrap();
        let mut records = DayRecords {
            sessions: Vec::new(),
            activities: Vec::new(),
            idle_periods: Vec::new(),
        };
        let mut allocations = Vec::new();
        let mut at = days.start() + TimeDelta::minutes(rng.next(600));
        for session in 1..=(1 + rng.next(4)) {
            let session_start = at;
            for row in 0..(1 + rng.next(8)) {
                let end = at + TimeDelta::minutes(1 + rng.next(90));
                let id = session * 100 + row;
                if rng.next(4) == 0 {
                    records.idle_periods.push(IdlePeriod {
                        id: IdlePeriodId(id),
                        session_id: SessionId(session),
                        started_at: at,
                        ended_at: end,
                        reason: IdleReason::Inactivity,
                    });
                } else {
                    records.activities.push(Activity {
                        id: ActivityId(id),
                        session_id: SessionId(session),
                        started_at: at,
                        ended_at: end,
                        details: details("Code.exe", "main.rs"),
                    });
                }
                if rng.next(2) == 0 {
                    let status = match rng.next(3) {
                        0 => AllocationStatus::Draft,
                        1 => AllocationStatus::Rejected,
                        _ => AllocationStatus::Approved,
                    };
                    let local = (at + TimeDelta::hours(7)).date_naive();
                    let mut a = allocation(id, &local.to_string(), status);
                    a.category = Some(ActivityCategory::Development);
                    let source = if records.idle_periods.last().map(|i| i.id.0) == Some(id) {
                        RowRef::Idle(IdlePeriodId(id))
                    } else {
                        RowRef::Activity(ActivityId(id))
                    };
                    a.slices = vec![Slice {
                        source,
                        start: at,
                        end,
                    }];
                    allocations.push(a);
                }
                at = end;
            }
            records.sessions.push(TrackingSession {
                id: SessionId(session),
                started_at: session_start,
                ended_at: Some(at),
                last_heartbeat_at: at,
                status: SessionStatus::Stopped,
            });
            at += TimeDelta::minutes(rng.next(240));
        }
        let input = EntryInput {
            allocations,
            ..EntryInput::default()
        };

        let plain = build_export(&days, &tz, &records, &PrivacyPolicy::default(), &options());
        let mut with = build_export_with_entries(
            &days,
            &tz,
            &records,
            &PrivacyPolicy::default(),
            &options(),
            &input,
        );
        // Every approved allocation of an exported date is exported once.
        let exported: usize = with
            .days
            .iter()
            .map(|d| d.entries.as_ref().unwrap().approved.len())
            .sum();
        let expected = input
            .allocations
            .iter()
            .filter(|a| {
                a.status == AllocationStatus::Approved
                    && with.days.iter().any(|d| d.date == a.local_date)
            })
            .count();
        assert_eq!(exported, expected, "seed {seed}");

        // Strip the 1.1 additions: what remains is the 1.0 document, byte for byte.
        with.schema_version = v1::SCHEMA_VERSION.to_owned();
        with.projects = None;
        with.summary.entries = None;
        for day in &mut with.days {
            day.entries = None;
        }
        assert_eq!(
            to_json(&with).unwrap(),
            to_json(&plain).unwrap(),
            "seed {seed}"
        );
    }
}
