//! End to end: SQLite store → `export_snapshot` → `build_export` → JSON text, and
//! store → `entries_snapshot` → `build_export_with_entries` → JSON text (schema 1.1).
#![expect(clippy::unwrap_used, reason = "tests")]

use chrono::{DateTime, TimeDelta, Utc};
use serde_json::Value;
use worklog_core::{
    ActivityDetails, ActivityStore, MatchKind, NewSegment, PrivacyAction, PrivacyRule,
    SegmentUpdate, SessionStatus, TitleState,
};
use worklog_correlation::{ActivityCategory, AllocationBasis, RowRef, Slice, UnobservedRange};
use worklog_evidence::EvidenceUid;
use worklog_exporter::{
    Contents, DateRange, EntryInput, ExportOptions, ProjectInfo, build_export,
    build_export_with_entries, document_from_store, document_with_offsets_from_store, to_json, v1,
};
use worklog_storage::{AllocationSource, EntryFields, NewAllocation, ReviewDay, SqliteStore};

fn utc(s: &str) -> DateTime<Utc> {
    s.parse().unwrap()
}

fn details(name: &str, title: &str) -> ActivityDetails {
    ActivityDetails {
        pid: Some(9_876),
        process_name: Some(name.into()),
        executable_path: Some(format!(r"C:\Users\someone\Tools\{name}")),
        window_title: Some(title.into()),
        title_state: TitleState::Full,
    }
}

#[test]
fn stored_identities_hidden_by_rules_never_reach_the_file() {
    let mut store = SqliteStore::open_in_memory().unwrap();
    // Recorded before the rules existed, so the rows still hold full identity.
    let session = store.start_session(utc("2026-12-07T02:00:00Z")).unwrap();
    let mut open = None;
    for (at, name, title) in [
        ("2026-12-07T02:00:00Z", "Code.exe", "main.rs"),
        ("2026-12-07T02:10:00Z", "SecretVault.exe", "vault: payroll"),
        ("2026-12-07T02:20:00Z", "Teams.exe", "Chat with Client Zeta"),
    ] {
        open = store
            .apply_update(&SegmentUpdate {
                session_id: session.id,
                heartbeat_at: utc(at),
                extend: open.map(|o| (o, utc(at))),
                discard: None,
                open: Some((NewSegment::Activity(details(name, title)), utc(at))),
            })
            .unwrap();
    }
    store
        .finish_session(
            session.id,
            utc("2026-12-07T02:30:00Z"),
            SessionStatus::Stopped,
            open.map(|o| (o, utc("2026-12-07T02:30:00Z"))),
        )
        .unwrap();
    let now = utc("2026-12-07T05:00:00Z");
    for rule in [
        PrivacyRule::new(
            MatchKind::ProcessName,
            "secretvault",
            PrivacyAction::Exclude,
        ),
        PrivacyRule::new(
            MatchKind::TitleContains,
            "client zeta",
            PrivacyAction::RedactTitle,
        ),
    ] {
        store.add_privacy_rule(&rule.unwrap(), now).unwrap();
    }

    let days = DateRange::single("2026-12-07".parse().unwrap())
        .resolve(&Utc)
        .unwrap();
    let snapshot = store.export_snapshot(days.start(), days.end()).unwrap();
    let doc = build_export(
        &days,
        &Utc,
        &snapshot.records,
        &snapshot.policy,
        &ExportOptions {
            time_zone_name: Some("UTC".into()),
            gap_threshold: TimeDelta::seconds(10),
            generated_at: now,
            generator_version: "test".into(),
        },
    );
    let text = String::from_utf8(to_json(&doc).unwrap()).unwrap();

    for leaked in [
        "SecretVault",
        "secretvault",
        "payroll",
        "Client Zeta",
        "9876",
        "Tools",
    ] {
        assert!(!text.contains(leaked), "{leaked} leaked:\n{text}");
    }
    assert!(text.contains("main.rs"), "allowed titles stay");
    assert!(text.contains("Teams.exe"), "redacted apps keep their name");
    assert_eq!(doc.summary.active_ms, 30 * 60_000);
    assert_eq!(doc.privacy.enabled_rules.exclude, 1);
    assert_eq!(doc.privacy.enabled_rules.redact_title, 1);
    let kinds: Vec<_> = doc.days[0].applications.iter().map(|a| a.kind).collect();
    assert!(kinds.contains(&v1::AppKind::Excluded));
}

/// A finished session on 2026-12-07 (UTC) with three activities, recorded before the
/// rules that hide the second one and redact the third one's title.
fn recorded_store(now: DateTime<Utc>) -> SqliteStore {
    let mut store = SqliteStore::open_in_memory().unwrap();
    let session = store.start_session(utc("2026-12-07T02:00:00Z")).unwrap();
    let mut open = None;
    for (at, name, title) in [
        (
            "2026-12-07T02:00:00Z",
            "Code.exe",
            "main.rs - secret-client-repo",
        ),
        ("2026-12-07T02:10:00Z", "SecretVault.exe", "vault: payroll"),
        ("2026-12-07T02:20:00Z", "Teams.exe", "Chat with Client Zeta"),
    ] {
        open = store
            .apply_update(&SegmentUpdate {
                session_id: session.id,
                heartbeat_at: utc(at),
                extend: open.map(|o| (o, utc(at))),
                discard: None,
                open: Some((NewSegment::Activity(details(name, title)), utc(at))),
            })
            .unwrap();
    }
    store
        .finish_session(
            session.id,
            utc("2026-12-07T02:30:00Z"),
            SessionStatus::Stopped,
            open.map(|o| (o, utc("2026-12-07T02:30:00Z"))),
        )
        .unwrap();
    for rule in [
        PrivacyRule::new(
            MatchKind::ProcessName,
            "secretvault",
            PrivacyAction::Exclude,
        ),
        PrivacyRule::new(
            MatchKind::TitleContains,
            "client zeta",
            PrivacyAction::RedactTitle,
        ),
    ] {
        store.add_privacy_rule(&rule.unwrap(), now).unwrap();
    }
    store
}

#[test]
fn approved_entries_reach_the_file_without_identities_uids_or_descriptions() {
    const COMMIT: &str = "git:commit:0123456789abcdef0123456789abcdef01234567";
    let now = utc("2026-12-07T12:00:00Z");
    let mut store = recorded_store(now);
    let project = store
        .create_project_with("Worklog Assistant", Some("Retainer for Acme Corp"), now)
        .unwrap();
    store
        .create_project_with("Side Project", Some("Weekend idea"), now)
        .unwrap();

    let days = DateRange::single("2026-12-07".parse().unwrap())
        .resolve(&Utc)
        .unwrap();
    let day = ReviewDay {
        day: days.windows()[0],
        time_zone: "UTC".into(),
        utc_offset_minutes: 0,
        gap_threshold: TimeDelta::seconds(10),
        live: None,
        now,
    };
    let rows = store
        .export_snapshot(days.start(), days.end())
        .unwrap()
        .records
        .activities;
    let slice = |i: usize| Slice {
        source: RowRef::Activity(rows[i].id),
        start: rows[i].started_at,
        end: rows[i].ended_at,
    };
    // Approved: the Code.exe and the hidden SecretVault.exe time, linked to a commit.
    let observed = store
        .create_allocation(
            &NewAllocation {
                day: day.day,
                time_zone: day.time_zone.clone(),
                utc_offset_minutes: 0,
                project: Some(project),
                category: Some(ActivityCategory::Development),
                note: Some("Export contract tests".into()),
                source: AllocationSource::Suggestion {
                    suggestion_id: "a".repeat(64),
                    slices: vec![slice(0), slice(1)],
                    evidence: vec![
                        serde_json::from_value::<EvidenceUid>(Value::String(COMMIT.into()))
                            .unwrap(),
                    ],
                    edited: false,
                },
                basis: AllocationBasis::default(),
            },
            now,
        )
        .unwrap();
    // Approved: time added but not observed.
    let added = store
        .add_unobserved_time(
            &day,
            UnobservedRange {
                start: utc("2026-12-07T05:00:00Z"),
                end: utc("2026-12-07T05:30:00Z"),
            },
            &EntryFields {
                project: None,
                category: Some(ActivityCategory::MeetingDiscussion),
                note: None,
            },
        )
        .unwrap();
    // A draft on the Teams.exe time: counted, not exported.
    store
        .allocate_ranges(
            &day,
            &[slice(2)],
            &EntryFields {
                project: None,
                category: Some(ActivityCategory::MeetingDiscussion),
                note: Some("Draft note, not exported".into()),
            },
        )
        .unwrap();
    store.approve_allocations(&[observed, added], now).unwrap();

    let snapshot = store.entries_snapshot(days.windows()).unwrap();
    let input = EntryInput {
        allocations: snapshot.allocations,
        changes: snapshot.changes,
        evidence_kinds: snapshot.evidence_kinds,
        projects: snapshot
            .projects
            .into_iter()
            .map(|p| ProjectInfo {
                id: p.id,
                name: p.name,
                archived: p.archived,
            })
            .collect(),
    };
    let doc = build_export_with_entries(
        &days,
        &Utc,
        &snapshot.records,
        &snapshot.policy,
        &ExportOptions {
            time_zone_name: Some("UTC".into()),
            gap_threshold: TimeDelta::seconds(10),
            generated_at: now,
            generator_version: "test".into(),
        },
        &input,
    );
    let text = String::from_utf8(to_json(&doc).unwrap()).unwrap();

    // Nowhere in the file: hidden identities, ids of processes, paths, the evidence
    // uid, project descriptions, unused projects and the draft.
    for leaked in [
        "SecretVault",
        "secretvault",
        "payroll",
        "Client Zeta",
        "9876",
        "Tools",
        COMMIT,
        "0123456789abcdef",
        "Acme",
        "Retainer",
        "Side Project",
        "Weekend idea",
        "Draft note",
    ] {
        assert!(!text.contains(leaked), "{leaked} leaked:\n{text}");
    }
    // The entries part names no window title or process at all, not even allowed ones.
    let json: Value = serde_json::from_str(&text).unwrap();
    let entries_part = serde_json::to_string(&[
        &json["projects"],
        &json["summary"]["entries"],
        &json["days"][0]["entries"],
    ])
    .unwrap();
    for identity in [
        "main.rs",
        "secret-client-repo",
        "Code.exe",
        "Teams.exe",
        ".exe",
    ] {
        assert!(
            !entries_part.contains(identity),
            "{identity} in the entries:\n{entries_part}"
        );
    }

    assert_eq!(doc.schema_version, "1.1");
    assert!(
        text.contains("Worklog Assistant"),
        "the used project's name"
    );
    assert!(text.contains("Export contract tests"), "the approved note");
    let entries = doc.days[0].entries.as_ref().unwrap();
    let ids: Vec<_> = entries.approved.iter().map(|e| e.id).collect();
    assert_eq!(ids, [observed.0, added.0]);
    assert_eq!(entries.summary.approved_count, 2);
    assert_eq!(entries.summary.draft_count, 1);
    assert_eq!(entries.summary.observed_active_ms, 20 * 60_000);
    assert_eq!(entries.summary.unobserved_ms, 30 * 60_000);
    let first = &entries.approved[0];
    assert_eq!(first.project_id, Some(project.0));
    assert_eq!(first.kind, v1::EntryKind::Observed);
    assert_eq!(
        first.evidence.values().sum::<u32>(),
        1,
        "counted, not named"
    );
    let projects = doc.projects.as_ref().unwrap();
    assert_eq!(projects.len(), 1);
    assert_eq!(projects[0].name, "Worklog Assistant");
    // Unobserved time stays out of the observed totals.
    assert_eq!(doc.summary.tracked_ms, 30 * 60_000);
}

#[test]
fn entry_offsets_come_beside_an_unchanged_document() {
    let now = utc("2026-12-07T12:00:00Z");
    let mut store = recorded_store(now);
    let days = DateRange::single("2026-12-07".parse().unwrap())
        .resolve(&Utc)
        .unwrap();
    // Decided at UTC+07:00, exported in UTC.
    let day = ReviewDay {
        day: days.windows()[0],
        time_zone: "Asia/Jakarta".into(),
        utc_offset_minutes: 420,
        gap_threshold: TimeDelta::seconds(10),
        live: None,
        now,
    };
    let fields = EntryFields {
        project: None,
        category: Some(ActivityCategory::OtherWork),
        note: None,
    };
    let range = |start: &str, end: &str| UnobservedRange {
        start: utc(start),
        end: utc(end),
    };
    let approved = store
        .add_unobserved_time(
            &day,
            range("2026-12-07T05:00:00Z", "2026-12-07T05:30:00Z"),
            &fields,
        )
        .unwrap();
    store
        .add_unobserved_time(
            &day,
            range("2026-12-07T06:00:00Z", "2026-12-07T06:30:00Z"),
            &fields,
        )
        .unwrap();
    store.approve_allocations(&[approved], now).unwrap();

    let options = ExportOptions {
        time_zone_name: Some("UTC".into()),
        gap_threshold: TimeDelta::seconds(10),
        generated_at: now,
        generator_version: "test".into(),
    };
    let (document, offsets) =
        document_with_offsets_from_store(&store, &days, &Utc, &options).unwrap();
    let exported =
        document_from_store(&store, &days, &Utc, &options, Contents::EntriesAndActivity).unwrap();
    assert_eq!(document, exported);
    let offsets: Vec<(i64, i32)> = offsets
        .iter()
        .map(|(id, offset)| (*id, offset.local_minus_utc()))
        .collect();
    assert_eq!(offsets, [(approved.0, 7 * 3600)], "approved entries only");
}
