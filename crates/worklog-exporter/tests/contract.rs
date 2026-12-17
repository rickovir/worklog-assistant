//! Tests of the export file contract (schema 1.x, ADR-0007).
//!
//! The golden file `docs/schema/activity-export-v1.example.json` is the published
//! example. Regenerate it deliberately with `UPDATE_GOLDEN=1 cargo test -p
//! worklog-exporter --test contract`, and bump `SCHEMA_VERSION` when the change is not
//! purely additive.
//!
//! `docs/schema/activity-export-v1.1.example.json` is the same day with your approved
//! entries (schema 1.1, ADR-0019). The 1.0 file is frozen: a change that alters it is a
//! change to 1.0, not to 1.1.
#![expect(clippy::unwrap_used, reason = "tests")]

use std::collections::HashMap;
use std::path::PathBuf;

use chrono::{DateTime, FixedOffset, TimeDelta, Utc};
use serde_json::Value;
use worklog_core::{
    Activity, ActivityDetails, ActivityId, DayRecords, IdlePeriod, IdlePeriodId, IdleReason,
    MatchKind, PrivacyAction, PrivacyPolicy, PrivacyRule, SessionId, SessionStatus,
    TitleCaptureMode, TitleState, TrackingSession,
};
use worklog_correlation::{
    ActivityCategory, Allocation, AllocationBasis, AllocationId, AllocationOrigin,
    AllocationStatus, RowRef, Slice, UnobservedRange,
};
use worklog_evidence::{EvidenceKind, EvidenceUid, ProjectId};
use worklog_exporter::{
    DateRange, EntryInput, ExportDays, ExportOptions, ProjectInfo, build_export,
    build_export_with_entries, to_json, v1, write_export,
};

fn utc(s: &str) -> DateTime<Utc> {
    s.parse().unwrap()
}

fn activity(start: &str, end: &str, details: ActivityDetails) -> Activity {
    Activity {
        id: ActivityId(0),
        session_id: SessionId(7),
        started_at: utc(start),
        ended_at: utc(end),
        details,
    }
}

fn app(name: &str, title: Option<&str>, state: TitleState) -> ActivityDetails {
    ActivityDetails {
        pid: Some(31_337),
        process_name: Some(name.into()),
        executable_path: Some(format!(r"C:\Users\someone\AppData\Local\{name}")),
        window_title: title.map(Into::into),
        title_state: state,
    }
}

fn idle(start: &str, end: &str, reason: IdleReason) -> IdlePeriod {
    IdlePeriod {
        id: IdlePeriodId(0),
        session_id: SessionId(7),
        started_at: utc(start),
        ended_at: utc(end),
        reason,
    }
}

fn tz() -> FixedOffset {
    FixedOffset::east_opt(7 * 3600).unwrap()
}

/// The records of the Phase 3 proposal's example: one day at UTC+07:00 with one session.
fn example_records() -> DayRecords {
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
                "2026-12-07T02:00:00Z",
                "2026-12-07T02:25:00Z",
                app(
                    "Code.exe",
                    Some("reporting.rs - worklog-assistant - Visual Studio Code"),
                    TitleState::Full,
                ),
            ),
            // Excluded by a rule. The identity is still present here on purpose: the
            // exporter must drop it even if a caller forgot to filter.
            activity(
                "2026-12-07T02:25:00Z",
                "2026-12-07T02:31:00Z",
                app("KeePass.exe", Some("Passwords.kdbx"), TitleState::Excluded),
            ),
            activity(
                "2026-12-07T02:36:00Z",
                "2026-12-07T02:44:00Z",
                app("chrome.exe", None, TitleState::Redacted),
            ),
            activity(
                "2026-12-07T02:55:00Z",
                "2026-12-07T03:00:00Z",
                app("chrome.exe", None, TitleState::Redacted),
            ),
        ],
        idle_periods: vec![
            idle(
                "2026-12-07T02:31:00Z",
                "2026-12-07T02:36:00Z",
                IdleReason::Locked,
            ),
            idle(
                "2026-12-07T02:44:00Z",
                "2026-12-07T02:50:00Z",
                IdleReason::Inactivity,
            ),
        ],
    }
}

fn example_policy() -> PrivacyPolicy {
    PrivacyPolicy {
        title_mode: TitleCaptureMode::Full,
        rules: vec![
            PrivacyRule::new(MatchKind::ProcessName, "KeePass", PrivacyAction::Exclude).unwrap(),
            PrivacyRule::new(
                MatchKind::ProcessName,
                "chrome.exe",
                PrivacyAction::RedactTitle,
            )
            .unwrap(),
        ],
    }
}

fn example_days() -> ExportDays {
    DateRange::single("2026-12-07".parse().unwrap())
        .resolve(&tz())
        .unwrap()
}

fn example_options() -> ExportOptions {
    ExportOptions {
        time_zone_name: Some("Asia/Bangkok".into()),
        gap_threshold: TimeDelta::seconds(10),
        generated_at: utc("2026-12-07T12:05:31.204Z"),
        generator_version: "0.1.0".into(),
    }
}

/// The example from the Phase 3 proposal: one day at UTC+07:00 with one session.
fn example() -> v1::ExportDocument {
    build_export(
        &example_days(),
        &tz(),
        &example_records(),
        &example_policy(),
        &example_options(),
    )
}

fn golden_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/schema/activity-export-v1.example.json")
}

#[test]
fn golden_file_matches() {
    let actual = String::from_utf8(to_json(&example()).unwrap()).unwrap();
    let path = golden_path();
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        std::fs::write(&path, &actual).unwrap();
    }
    // Git may check the file out with CRLF line endings on Windows.
    let expected = std::fs::read_to_string(&path)
        .unwrap()
        .replace("\r\n", "\n");
    assert_eq!(
        actual, expected,
        "the export format changed; see the module docs before updating the golden file"
    );
}

#[test]
fn documents_round_trip_through_json() {
    let doc = example();
    let bytes = to_json(&doc).unwrap();
    let back: v1::ExportDocument = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(back, doc);
    // And through a file written atomically.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("export.json");
    let written = write_export(&doc, &path).unwrap();
    assert_eq!(written, u64::try_from(bytes.len()).unwrap());
    let from_file: v1::ExportDocument =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(from_file, doc);
}

#[test]
fn schema_identifier_and_version_are_present() {
    let json: Value = serde_json::from_slice(&to_json(&example()).unwrap()).unwrap();
    assert_eq!(json["schema"], "worklog-assistant/activity-export");
    let version = json["schemaVersion"].as_str().unwrap();
    let (major, minor) = version.split_once('.').unwrap();
    assert_eq!(major, "1");
    assert!(minor.parse::<u32>().is_ok());
}

/// Calls `f` for every (key, value) pair in the document, at any depth.
fn walk(value: &Value, f: &mut impl FnMut(&str, &Value)) {
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                f(key, child);
                walk(child, f);
            }
        }
        Value::Array(items) => items.iter().for_each(|item| walk(item, f)),
        _ => {}
    }
}

#[test]
fn durations_are_integer_milliseconds_and_there_are_no_floats() {
    let json: Value = serde_json::from_slice(&to_json(&example()).unwrap()).unwrap();
    let mut durations = 0;
    walk(&json, &mut |key, value| {
        if key.ends_with("Ms") {
            durations += 1;
            assert!(value.is_i64(), "{key} = {value} is not an integer");
        }
        if let Value::Number(n) = value {
            assert!(!n.is_f64(), "{key} = {n} is a float");
        }
    });
    assert!(durations > 20);
}

#[test]
fn timestamps_use_the_fixed_utc_millisecond_format() {
    let json: Value = serde_json::from_slice(&to_json(&example()).unwrap()).unwrap();
    let mut count = 0;
    walk(&json, &mut |key, value| {
        let is_instant = matches!(
            key,
            "generatedAt"
                | "appliedAt"
                | "start"
                | "end"
                | "startedAt"
                | "endedAt"
                | "recordedUntil"
        );
        if is_instant && let Some(text) = value.as_str() {
            count += 1;
            assert_eq!(text.len(), 24, "{key} = {text}");
            assert!(
                text.ends_with('Z') && text.as_bytes()[19] == b'.',
                "{key} = {text}"
            );
        }
    });
    assert!(count > 10);
}

#[test]
fn pid_and_executable_paths_are_absent() {
    let text = String::from_utf8(to_json(&example()).unwrap()).unwrap();
    let json: Value = serde_json::from_str(&text).unwrap();
    walk(&json, &mut |key, _| {
        let key = key.to_ascii_lowercase();
        assert!(
            !key.contains("pid") && !key.contains("path"),
            "forbidden key {key}"
        );
    });
    assert!(!text.contains("31337"), "pid value leaked");
    assert!(
        !text.contains("AppData") && !text.contains(r"C:\\"),
        "path leaked"
    );
}

#[test]
fn excluded_identities_never_appear() {
    let text = String::from_utf8(to_json(&example()).unwrap()).unwrap();
    for leaked in ["KeePass", "keepass", "Passwords.kdbx"] {
        assert!(!text.contains(leaked), "{leaked} leaked");
    }
    let doc = example();
    let excluded = &doc.days[0].applications[2];
    assert_eq!(excluded.kind, v1::AppKind::Excluded);
    assert_eq!(excluded.key, "excluded");
    assert_eq!(excluded.process_name, None);
}

// ----- schema 1.1: your approved entries (ADR-0019) ------------------------------------

const COMMIT_A: &str = "git:commit:0123456789abcdef0123456789abcdef01234567";
const COMMIT_B: &str = "git:commit:fedcba9876543210fedcba9876543210fedcba98";

fn uid(text: &str) -> EvidenceUid {
    serde_json::from_value(Value::String(text.into())).unwrap()
}

/// The example's records with distinct row ids (1.0 does not export row ids).
fn numbered_records() -> DayRecords {
    let mut records = example_records();
    for (id, a) in (1..).zip(records.activities.iter_mut()) {
        a.id = ActivityId(id);
    }
    for (id, i) in (1..).zip(records.idle_periods.iter_mut()) {
        i.id = IdlePeriodId(id);
    }
    records
}

fn decision(id: i64, status: AllocationStatus, origin: AllocationOrigin) -> Allocation {
    Allocation {
        id: AllocationId(id),
        local_date: "2026-12-07".parse().unwrap(),
        time_zone: "Asia/Bangkok".into(),
        utc_offset_minutes: 420,
        project: None,
        category: None,
        note: None,
        status,
        origin,
        suggestion_id: None,
        slices: Vec::new(),
        unobserved: None,
        evidence: Vec::new(),
        basis: AllocationBasis::default(),
        engine_version: 1,
        created_at: utc("2026-12-07T11:50:00Z"),
        updated_at: utc("2026-12-07T11:50:00Z"),
        approved_at: None,
    }
}

fn slice(source: RowRef, start: &str, end: &str) -> Slice {
    Slice {
        source,
        start: utc(start),
        end: utc(end),
    }
}

/// The entries of the Stage 10 proposal's example: an approved observed entry (the
/// Code.exe activity and the locked idle period, backed by two commits), an approved
/// entry of time added but not observed, one draft and one rejected entry, and a project
/// no exported entry uses.
fn example_entries() -> EntryInput {
    let suggestion_id = "5".repeat(64);
    let observed = Allocation {
        project: Some(ProjectId(3)),
        category: Some(ActivityCategory::Development),
        note: Some("Export contract tests".into()),
        suggestion_id: Some(suggestion_id.clone()),
        slices: vec![
            slice(
                RowRef::Activity(ActivityId(1)),
                "2026-12-07T02:00:00Z",
                "2026-12-07T02:25:00Z",
            ),
            slice(
                RowRef::Idle(IdlePeriodId(1)),
                "2026-12-07T02:31:00Z",
                "2026-12-07T02:36:00Z",
            ),
        ],
        evidence: vec![uid(COMMIT_A), uid(COMMIT_B)],
        approved_at: Some(utc("2026-12-07T12:01:10Z")),
        updated_at: utc("2026-12-07T12:01:10Z"),
        ..decision(41, AllocationStatus::Approved, AllocationOrigin::Suggestion)
    };
    let draft = Allocation {
        project: Some(ProjectId(3)),
        slices: vec![slice(
            RowRef::Activity(ActivityId(3)),
            "2026-12-07T02:36:00Z",
            "2026-12-07T02:44:00Z",
        )],
        ..decision(42, AllocationStatus::Draft, AllocationOrigin::Manual)
    };
    let rejected = Allocation {
        project: Some(ProjectId(5)),
        suggestion_id: Some(suggestion_id),
        slices: vec![slice(
            RowRef::Activity(ActivityId(4)),
            "2026-12-07T02:55:00Z",
            "2026-12-07T03:00:00Z",
        )],
        ..decision(43, AllocationStatus::Rejected, AllocationOrigin::Suggestion)
    };
    let unobserved = Allocation {
        category: Some(ActivityCategory::MeetingDiscussion),
        unobserved: Some(UnobservedRange {
            start: utc("2026-12-07T05:00:00Z"),
            end: utc("2026-12-07T05:30:00Z"),
        }),
        approved_at: Some(utc("2026-12-07T12:02:00Z")),
        updated_at: utc("2026-12-07T12:02:00Z"),
        ..decision(
            44,
            AllocationStatus::Approved,
            AllocationOrigin::UnobservedManual,
        )
    };
    let allocations = vec![observed, draft, rejected, unobserved];
    EntryInput {
        changes: allocations.iter().map(|a| (a.id, Vec::new())).collect(),
        allocations,
        evidence_kinds: HashMap::from([
            (uid(COMMIT_A), EvidenceKind::Commit),
            (uid(COMMIT_B), EvidenceKind::Commit),
        ]),
        projects: vec![
            ProjectInfo {
                id: ProjectId(3),
                name: "Worklog Assistant".into(),
                archived: false,
            },
            ProjectInfo {
                id: ProjectId(5),
                name: "Unused Project".into(),
                archived: true,
            },
        ],
    }
}

/// The example day with the proposal's entries (schema 1.1).
fn example_1_1() -> v1::ExportDocument {
    build_export_with_entries(
        &example_days(),
        &tz(),
        &numbered_records(),
        &example_policy(),
        &example_options(),
        &example_entries(),
    )
}

fn golden_1_1_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/schema/activity-export-v1.1.example.json")
}

#[test]
fn golden_file_1_1_matches() {
    let actual = String::from_utf8(to_json(&example_1_1()).unwrap()).unwrap();
    let path = golden_1_1_path();
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        std::fs::write(&path, &actual).unwrap();
    }
    let expected = std::fs::read_to_string(&path)
        .unwrap()
        .replace("\r\n", "\n");
    assert_eq!(
        actual, expected,
        "the 1.1 export format changed; see the module docs before updating the golden file"
    );
}

#[test]
fn the_1_1_example_keeps_every_1_0_field() {
    let mut with = serde_json::to_value(example_1_1()).unwrap();
    let without = serde_json::to_value(example()).unwrap();
    assert_eq!(with["schemaVersion"], "1.1");
    // Removing the 1.1 additions gives the 1.0 example back.
    let doc = with.as_object_mut().unwrap();
    doc.insert("schemaVersion".into(), "1.0".into());
    doc.remove("projects").unwrap();
    doc["summary"].as_object_mut().unwrap().remove("entries");
    for day in doc["days"].as_array_mut().unwrap() {
        day.as_object_mut().unwrap().remove("entries").unwrap();
    }
    assert_eq!(with, without);
}

#[test]
fn the_1_1_example_shows_what_the_proposal_shows() {
    let doc = example_1_1();
    let projects: Vec<_> = doc
        .projects
        .as_ref()
        .unwrap()
        .iter()
        .map(|p| p.id)
        .collect();
    assert_eq!(projects, [3], "only projects an exported entry uses");
    let day = doc.days[0].entries.as_ref().unwrap();
    let ids: Vec<_> = day.approved.iter().map(|e| e.id).collect();
    assert_eq!(ids, [41, 44], "approved only, in start order");
    assert_eq!(day.summary.approved_count, 2);
    assert_eq!(day.summary.draft_count, 1);
    assert_eq!(day.summary.changed_count, 0);
    assert_eq!(Some(&day.summary), doc.summary.entries.as_ref());
    for entry in &day.approved {
        let total: i64 = entry.ranges.iter().map(|r| r.duration_ms).sum();
        assert_eq!(
            entry.observed_active_ms + entry.observed_idle_ms + entry.unobserved_ms,
            total
        );
        assert_eq!(
            entry.unobserved_ms > 0,
            entry.kind == v1::EntryKind::Unobserved
        );
    }
    // Unobserved time is never part of the observed totals.
    assert_eq!(doc.summary.tracked_ms, example().summary.tracked_ms);
}

#[test]
fn the_1_1_example_has_no_uids_and_uses_the_common_formats() {
    let text = String::from_utf8(to_json(&example_1_1()).unwrap()).unwrap();
    for leaked in [
        COMMIT_A,
        "0123456789abcdef",
        "fedcba98",
        "5555555555",
        "Unused Project",
    ] {
        assert!(!text.contains(leaked), "{leaked} leaked");
    }
    let json: Value = serde_json::from_str(&text).unwrap();
    let mut approved_at = 0;
    walk(&json, &mut |key, value| {
        if key.ends_with("Ms") {
            assert!(value.is_i64(), "{key} = {value} is not an integer");
        }
        if key == "approvedAt" {
            approved_at += 1;
            let text = value.as_str().unwrap();
            assert!(text.len() == 24 && text.ends_with('Z'), "{text}");
        }
    });
    assert_eq!(approved_at, 2);
}
