//! Tests of the export file contract (schema 1.x, ADR-0007).
//!
//! The golden file `docs/schema/activity-export-v1.example.json` is the published
//! example. Regenerate it deliberately with `UPDATE_GOLDEN=1 cargo test -p
//! worklog-exporter --test contract`, and bump `SCHEMA_VERSION` when the change is not
//! purely additive.
#![expect(clippy::unwrap_used, reason = "tests")]

use std::path::PathBuf;

use chrono::{DateTime, FixedOffset, TimeDelta, Utc};
use serde_json::Value;
use worklog_core::{
    Activity, ActivityDetails, ActivityId, DayRecords, IdlePeriod, IdlePeriodId, IdleReason,
    MatchKind, PrivacyAction, PrivacyPolicy, PrivacyRule, SessionId, SessionStatus,
    TitleCaptureMode, TitleState, TrackingSession,
};
use worklog_exporter::{DateRange, ExportOptions, build_export, to_json, v1, write_export};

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

/// The example from the Phase 3 proposal: one day at UTC+07:00 with one session.
fn example() -> v1::ExportDocument {
    let tz = FixedOffset::east_opt(7 * 3600).unwrap();
    let records = DayRecords {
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
    };
    let policy = PrivacyPolicy {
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
    };
    let days = DateRange::single("2026-12-07".parse().unwrap())
        .resolve(&tz)
        .unwrap();
    build_export(
        &days,
        &tz,
        &records,
        &policy,
        &ExportOptions {
            time_zone_name: Some("Asia/Bangkok".into()),
            gap_threshold: TimeDelta::seconds(10),
            generated_at: utc("2026-12-07T12:05:31.204Z"),
            generator_version: "0.1.0".into(),
        },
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
