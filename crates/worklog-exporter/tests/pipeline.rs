//! End to end: SQLite store → `export_snapshot` → `build_export` → JSON text.
#![expect(clippy::unwrap_used, reason = "tests")]

use chrono::{DateTime, TimeDelta, Utc};
use worklog_core::{
    ActivityDetails, ActivityStore, MatchKind, NewSegment, PrivacyAction, PrivacyRule,
    SegmentUpdate, SessionStatus, TitleState,
};
use worklog_exporter::{DateRange, ExportOptions, build_export, to_json, v1};
use worklog_storage::SqliteStore;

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
