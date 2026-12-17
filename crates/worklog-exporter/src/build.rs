//! Builds a [`v1::ExportDocument`] from privacy-filtered records.
//!
//! Each day is computed with `worklog_core::build_daily_dashboard`, so totals, clipping at
//! midnight and unrecorded gaps match the dashboard exactly (ADR-0006). The live tail is
//! never applied: an export contains stored data only.

use std::collections::BTreeMap;

use chrono::{DateTime, Offset, TimeDelta, TimeZone, Utc};
use worklog_core::{
    ActivityDetails, AppKind as CoreAppKind, AppUsage, DailyDashboard, DayRecords, DayWindow,
    IdleReason as CoreIdleReason, PrivacyAction, PrivacyPolicy, SessionStatus as CoreStatus,
    TimelineEntry as CoreEntry, TitleCaptureMode, TitleState as CoreTitleState, TrackingSession,
    build_daily_dashboard,
};

use crate::range::ExportDays;
use crate::timestamp::truncate_to_millis;
use crate::v1;

/// Everything about an export that does not come from the database.
#[derive(Debug, Clone)]
pub struct ExportOptions {
    /// IANA name of the time zone the dates refer to, if known.
    pub time_zone_name: Option<String>,
    /// The tracker's gap threshold; longer holes inside a session are "unrecorded".
    pub gap_threshold: TimeDelta,
    /// When the export is made.
    pub generated_at: DateTime<Utc>,
    /// Version of the application writing the file.
    pub generator_version: String,
}

/// Builds the export document.
///
/// `records` and `policy` must come from one read snapshot covering
/// `days.start()..days.end()`, with the policy already applied to the activities (as
/// `worklog_storage::SqliteStore::export_snapshot` returns them). `tz` must be the zone
/// `days` was resolved in.
#[must_use]
pub fn build_export<Tz: TimeZone>(
    days: &ExportDays,
    tz: &Tz,
    records: &DayRecords,
    policy: &PrivacyPolicy,
    options: &ExportOptions,
) -> v1::ExportDocument {
    let generated_at = truncate_to_millis(options.generated_at);
    let mut sessions: BTreeMap<i64, v1::Session> = BTreeMap::new();
    let mut summary = v1::RangeSummary {
        day_count: u32::try_from(days.windows().len()).unwrap_or(u32::MAX),
        ..v1::RangeSummary::default()
    };
    let mut out_days = Vec::with_capacity(days.windows().len());

    for window in days.windows() {
        let dashboard = build_daily_dashboard(
            *window,
            records_for_day(records, window),
            options.gap_threshold,
            None,
            generated_at,
        );
        for timeline in &dashboard.sessions {
            sessions
                .entry(timeline.session.id.0)
                .or_insert_with(|| session(&timeline.session));
        }
        let s = &dashboard.summary;
        summary.tracked_ms += s.tracked_ms;
        summary.active_ms += s.active_ms;
        summary.idle_ms += s.idle_ms;
        summary.inactivity_ms += s.inactivity_ms;
        summary.locked_ms += s.locked_ms;
        summary.unrecorded_ms += s.unrecorded_ms;
        out_days.push(day(window, tz, dashboard));
    }

    let mut sessions: Vec<v1::Session> = sessions.into_values().collect();
    sessions.sort_by_key(|s| (s.started_at, s.id));
    summary.session_count = count(sessions.len());
    summary.interrupted_session_count = count(
        sessions
            .iter()
            .filter(|s| s.status == v1::SessionStatus::Interrupted)
            .count(),
    );

    v1::ExportDocument {
        schema: v1::SCHEMA_ID.to_owned(),
        schema_version: v1::SCHEMA_VERSION.to_owned(),
        generated_at,
        generator: v1::Generator {
            name: v1::GENERATOR_NAME.to_owned(),
            version: options.generator_version.clone(),
        },
        range: v1::ExportRange {
            start_date: days.range().start(),
            end_date: days.range().end(),
            start: days.start(),
            end: days.end(),
            time_zone: v1::TimeZoneInfo {
                name: options.time_zone_name.clone(),
                source: v1::TimeZoneSource::Os,
            },
        },
        privacy: privacy(policy, generated_at),
        summary,
        sessions,
        projects: None,
        repositories: None,
        days: out_days,
    }
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// The rows that can contribute to `window`. Sessions are few, so all are passed; the
/// builder decides overlap with the same rules as the dashboard.
fn records_for_day(records: &DayRecords, window: &DayWindow) -> DayRecords {
    let overlaps =
        |start: DateTime<Utc>, end: DateTime<Utc>| start < window.end && end > window.start;
    DayRecords {
        sessions: records.sessions.clone(),
        activities: records
            .activities
            .iter()
            .filter(|a| overlaps(a.started_at, a.ended_at))
            .cloned()
            .collect(),
        idle_periods: records
            .idle_periods
            .iter()
            .filter(|i| overlaps(i.started_at, i.ended_at))
            .cloned()
            .collect(),
    }
}

fn privacy(policy: &PrivacyPolicy, applied_at: DateTime<Utc>) -> v1::PrivacyInfo {
    let enabled = |action: PrivacyAction| {
        count(
            policy
                .rules
                .iter()
                .filter(|r| r.enabled && r.action == action)
                .count(),
        )
    };
    v1::PrivacyInfo {
        applied_at,
        title_mode: match policy.title_mode {
            TitleCaptureMode::Full => v1::TitleMode::Full,
            TitleCaptureMode::Redacted => v1::TitleMode::Redacted,
        },
        enabled_rules: v1::RuleCounts {
            exclude: enabled(PrivacyAction::Exclude),
            redact_title: enabled(PrivacyAction::RedactTitle),
        },
        development_activity: None,
    }
}

fn session(session: &TrackingSession) -> v1::Session {
    v1::Session {
        id: session.id.0,
        status: match session.status {
            CoreStatus::Active => v1::SessionStatus::Active,
            CoreStatus::Stopped => v1::SessionStatus::Stopped,
            CoreStatus::Interrupted => v1::SessionStatus::Interrupted,
        },
        started_at: session.started_at,
        ended_at: session.ended_at,
        recorded_until: session.last_heartbeat_at,
    }
}

fn offset_at<Tz: TimeZone>(tz: &Tz, at: DateTime<Utc>) -> String {
    tz.offset_from_utc_datetime(&at.naive_utc())
        .fix()
        .to_string()
}

fn day<Tz: TimeZone>(window: &DayWindow, tz: &Tz, dashboard: DailyDashboard) -> v1::Day {
    let s = dashboard.summary;
    let mut sessions = Vec::with_capacity(dashboard.sessions.len());
    let mut timeline = Vec::new();
    for part in dashboard.sessions {
        let session_id = part.session.id.0;
        sessions.push(v1::DaySession {
            session_id,
            start: part.started_at,
            end: part.ended_at,
            starts_before_day: part.starts_before_day,
            ends_after_day: part.ends_after_day,
            active_ms: part.active_ms,
            idle_ms: part.idle_ms,
        });
        timeline.extend(part.entries.into_iter().map(|e| entry(session_id, e)));
    }
    timeline.sort_by_key(|e| (e.start(), e.session_id()));

    v1::Day {
        date: window.date,
        start: window.start,
        end: window.end,
        utc_offset_at_start: offset_at(tz, window.start),
        // The offset in effect during the last instant of the day.
        utc_offset_at_end: offset_at(tz, window.end - TimeDelta::milliseconds(1)),
        summary: v1::DaySummary {
            tracked_ms: s.tracked_ms,
            active_ms: s.active_ms,
            idle_ms: s.idle_ms,
            inactivity_ms: s.inactivity_ms,
            locked_ms: s.locked_ms,
            unrecorded_ms: s.unrecorded_ms,
            session_count: s.session_count,
            interrupted_session_count: s.interrupted_count,
        },
        sessions,
        applications: dashboard.apps.into_iter().map(application).collect(),
        timeline,
        activity: None,
        entries: None,
    }
}

fn application(usage: AppUsage) -> v1::Application {
    let kind = match usage.kind {
        CoreAppKind::Application => v1::AppKind::Application,
        CoreAppKind::Excluded => v1::AppKind::Excluded,
        CoreAppKind::Unknown => v1::AppKind::Unknown,
    };
    v1::Application {
        kind,
        key: usage.key,
        process_name: if kind == v1::AppKind::Application {
            usage.name
        } else {
            None
        },
        active_ms: usage.active_ms,
        activity_count: usage.activity_count,
    }
}

fn entry(session_id: i64, entry: CoreEntry) -> v1::TimelineEntry {
    match entry {
        CoreEntry::Activity {
            started_at,
            ended_at,
            duration_ms,
            app: details,
        } => v1::TimelineEntry::Activity {
            session_id,
            start: started_at,
            end: ended_at,
            duration_ms,
            app: app(details),
        },
        CoreEntry::Idle {
            started_at,
            ended_at,
            duration_ms,
            reason,
        } => v1::TimelineEntry::Idle {
            session_id,
            reason: match reason {
                CoreIdleReason::Inactivity => v1::IdleReason::Inactivity,
                CoreIdleReason::Locked => v1::IdleReason::Locked,
            },
            start: started_at,
            end: ended_at,
            duration_ms,
        },
        CoreEntry::Gap {
            started_at,
            ended_at,
            duration_ms,
        } => v1::TimelineEntry::Unrecorded {
            session_id,
            start: started_at,
            end: ended_at,
            duration_ms,
        },
    }
}

/// Maps privacy-filtered details to the contract. PID and executable path are dropped
/// here; an excluded activity keeps no identity even if the input carried one.
fn app(details: ActivityDetails) -> v1::App {
    match details.title_state {
        CoreTitleState::Excluded => v1::App {
            kind: v1::AppKind::Excluded,
            process_name: None,
            title_state: v1::TitleState::Excluded,
            window_title: None,
        },
        state => v1::App {
            kind: if details.process_name.is_some() {
                v1::AppKind::Application
            } else {
                v1::AppKind::Unknown
            },
            process_name: details.process_name,
            title_state: match state {
                CoreTitleState::Full => v1::TitleState::Full,
                CoreTitleState::Redacted => v1::TitleState::Redacted,
                CoreTitleState::Unavailable | CoreTitleState::Excluded => {
                    v1::TitleState::Unavailable
                }
            },
            window_title: if state == CoreTitleState::Full {
                details.window_title
            } else {
                None
            },
        },
    }
}

#[cfg(test)]
mod tests {
    use chrono::{FixedOffset, NaiveDate};
    use worklog_core::{
        Activity, ActivityId, IdlePeriod, IdlePeriodId, IdleReason, PrivacyRule, SessionId,
        SessionStatus,
    };

    use super::*;
    use crate::range::DateRange;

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

    fn session(id: i64, start: &str, end: Option<&str>, status: SessionStatus) -> TrackingSession {
        TrackingSession {
            id: SessionId(id),
            started_at: utc(start),
            ended_at: end.map(utc),
            last_heartbeat_at: utc(end.unwrap_or(start)),
            status,
        }
    }

    fn details(name: Option<&str>, title: Option<&str>, state: CoreTitleState) -> ActivityDetails {
        ActivityDetails {
            pid: Some(4242),
            process_name: name.map(str::to_owned),
            executable_path: name.map(|n| format!(r"C:\Users\someone\Apps\{n}")),
            window_title: title.map(str::to_owned),
            title_state: state,
        }
    }

    fn activity(session: i64, start: &str, end: &str, details: ActivityDetails) -> Activity {
        Activity {
            id: ActivityId(0),
            session_id: SessionId(session),
            started_at: utc(start),
            ended_at: utc(end),
            details,
        }
    }

    fn idle(session: i64, start: &str, end: &str, reason: IdleReason) -> IdlePeriod {
        IdlePeriod {
            id: IdlePeriodId(0),
            session_id: SessionId(session),
            started_at: utc(start),
            ended_at: utc(end),
            reason,
        }
    }

    fn options() -> ExportOptions {
        ExportOptions {
            time_zone_name: Some("Asia/Bangkok".into()),
            gap_threshold: TimeDelta::seconds(10),
            generated_at: utc("2026-12-07T12:05:31.204999Z"),
            generator_version: "0.1.0".into(),
        }
    }

    fn export(start: &str, end: &str, records: &DayRecords) -> v1::ExportDocument {
        let days = DateRange::new(date(start), date(end))
            .unwrap()
            .resolve(&tz())
            .unwrap();
        build_export(&days, &tz(), records, &PrivacyPolicy::default(), &options())
    }

    #[test]
    fn empty_range_has_every_day_with_zeros() {
        let doc = export("2026-12-05", "2026-12-07", &DayRecords::default());
        assert_eq!(doc.schema, v1::SCHEMA_ID);
        assert_eq!(doc.schema_version, v1::SCHEMA_VERSION);
        assert_eq!(doc.days.len(), 3);
        assert_eq!(doc.summary.day_count, 3);
        assert!(
            doc.days
                .iter()
                .all(|d| d.summary == v1::DaySummary::default()
                    && d.sessions.is_empty()
                    && d.applications.is_empty()
                    && d.timeline.is_empty())
        );
        assert!(doc.sessions.is_empty());
        assert_eq!(doc.range.start, utc("2026-12-04T17:00:00Z"));
        assert_eq!(doc.range.end, utc("2026-12-07T17:00:00Z"));
        assert_eq!(doc.generated_at, utc("2026-12-07T12:05:31.204Z"));
    }

    #[test]
    fn a_session_crossing_midnight_is_split_and_counted_once() {
        // 23:00–01:00 local (UTC+7).
        let records = DayRecords {
            sessions: vec![session(
                3,
                "2026-12-06T16:00:00Z",
                Some("2026-12-06T18:00:00Z"),
                SessionStatus::Interrupted,
            )],
            activities: vec![activity(
                3,
                "2026-12-06T16:00:00Z",
                "2026-12-06T18:00:00Z",
                details(Some("Code.exe"), None, CoreTitleState::Redacted),
            )],
            idle_periods: vec![],
        };
        let doc = export("2026-12-06", "2026-12-07", &records);
        let [first, second] = &doc.days[..] else {
            panic!("two days expected")
        };
        assert_eq!(first.summary.active_ms, 60 * MIN);
        assert_eq!(second.summary.active_ms, 60 * MIN);
        assert!(first.sessions[0].ends_after_day && second.sessions[0].starts_before_day);
        assert_eq!(first.summary.interrupted_session_count, 1);
        assert_eq!(second.summary.interrupted_session_count, 1);
        assert_eq!(doc.summary.active_ms, 120 * MIN);
        assert_eq!(doc.summary.session_count, 1, "distinct sessions");
        assert_eq!(doc.summary.interrupted_session_count, 1);
        assert_eq!(doc.sessions.len(), 1);
        assert_eq!(
            doc.sessions[0].started_at,
            utc("2026-12-06T16:00:00Z"),
            "unclipped"
        );
    }

    #[test]
    fn timeline_distinguishes_activity_idle_and_unrecorded() {
        let records = DayRecords {
            sessions: vec![session(
                7,
                "2026-12-07T02:00:00Z",
                Some("2026-12-07T03:00:00Z"),
                SessionStatus::Stopped,
            )],
            activities: vec![
                activity(
                    7,
                    "2026-12-07T02:00:00Z",
                    "2026-12-07T02:30:00Z",
                    details(Some("Code.exe"), Some("main.rs"), CoreTitleState::Full),
                ),
                activity(
                    7,
                    "2026-12-07T02:50:00Z",
                    "2026-12-07T03:00:00Z",
                    details(None, None, CoreTitleState::Unavailable),
                ),
            ],
            idle_periods: vec![idle(
                7,
                "2026-12-07T02:30:00Z",
                "2026-12-07T02:40:00Z",
                IdleReason::Locked,
            )],
        };
        let doc = export("2026-12-07", "2026-12-07", &records);
        let day = &doc.days[0];
        let types: Vec<&str> = day
            .timeline
            .iter()
            .map(|e| match e {
                v1::TimelineEntry::Activity { .. } => "activity",
                v1::TimelineEntry::Idle { .. } => "idle",
                v1::TimelineEntry::Unrecorded { .. } => "unrecorded",
            })
            .collect();
        assert_eq!(types, ["activity", "idle", "unrecorded", "activity"]);
        assert_eq!(day.summary.unrecorded_ms, 10 * MIN);
        assert_eq!(day.summary.locked_ms, 10 * MIN);
        assert_eq!(day.summary.tracked_ms, 50 * MIN);
        let v1::TimelineEntry::Activity { app, .. } = &day.timeline[3] else {
            panic!("activity expected")
        };
        assert_eq!(app.kind, v1::AppKind::Unknown);
        assert_eq!(day.applications[1].kind, v1::AppKind::Unknown);
    }

    #[test]
    fn excluded_activities_lose_identity_even_if_the_input_had_some() {
        let records = DayRecords {
            sessions: vec![session(
                1,
                "2026-12-07T02:00:00Z",
                Some("2026-12-07T02:10:00Z"),
                SessionStatus::Stopped,
            )],
            activities: vec![activity(
                1,
                "2026-12-07T02:00:00Z",
                "2026-12-07T02:10:00Z",
                details(
                    Some("Secret.exe"),
                    Some("Top secret"),
                    CoreTitleState::Excluded,
                ),
            )],
            idle_periods: vec![],
        };
        let doc = export("2026-12-07", "2026-12-07", &records);
        let json = serde_json::to_string(&doc).unwrap();
        assert!(!json.contains("Secret"), "{json}");
        assert!(!json.contains("4242"));
        assert_eq!(doc.days[0].applications[0].kind, v1::AppKind::Excluded);
        assert_eq!(doc.days[0].applications[0].process_name, None);
    }

    #[test]
    fn titles_appear_only_in_full_state() {
        let records = DayRecords {
            sessions: vec![session(
                1,
                "2026-12-07T02:00:00Z",
                Some("2026-12-07T02:10:00Z"),
                SessionStatus::Stopped,
            )],
            activities: vec![activity(
                1,
                "2026-12-07T02:00:00Z",
                "2026-12-07T02:10:00Z",
                // Inconsistent input on purpose: a redacted row must never carry a title.
                details(
                    Some("chrome.exe"),
                    Some("Inbox (3)"),
                    CoreTitleState::Redacted,
                ),
            )],
            idle_periods: vec![],
        };
        let json = serde_json::to_string(&export("2026-12-07", "2026-12-07", &records)).unwrap();
        assert!(!json.contains("Inbox"));
        assert!(json.contains("\"titleState\":\"redacted\""));
    }

    #[test]
    fn a_running_session_ends_at_its_last_checkpoint() {
        let mut running = session(2, "2026-12-07T02:00:00Z", None, SessionStatus::Active);
        running.last_heartbeat_at = utc("2026-12-07T02:10:00Z");
        let records = DayRecords {
            sessions: vec![running],
            activities: vec![activity(
                2,
                "2026-12-07T02:00:00Z",
                "2026-12-07T02:10:00Z",
                details(Some("Code.exe"), None, CoreTitleState::Redacted),
            )],
            idle_periods: vec![],
        };
        // generated_at is hours later; nothing is extended to it.
        let doc = export("2026-12-07", "2026-12-07", &records);
        assert_eq!(doc.summary.active_ms, 10 * MIN);
        assert_eq!(doc.summary.unrecorded_ms, 0);
        assert_eq!(doc.sessions[0].status, v1::SessionStatus::Active);
        assert_eq!(doc.sessions[0].ended_at, None);
        assert_eq!(doc.sessions[0].recorded_until, utc("2026-12-07T02:10:00Z"));
    }

    #[test]
    fn privacy_section_counts_enabled_rules_without_patterns() {
        let mut disabled = PrivacyRule::new(
            worklog_core::MatchKind::TitleContains,
            "Client X",
            PrivacyAction::RedactTitle,
        )
        .unwrap();
        disabled.enabled = false;
        let policy = PrivacyPolicy {
            title_mode: TitleCaptureMode::Redacted,
            rules: vec![
                PrivacyRule::new(
                    worklog_core::MatchKind::ProcessName,
                    "KeePass",
                    PrivacyAction::Exclude,
                )
                .unwrap(),
                disabled,
            ],
        };
        let days = DateRange::single(date("2026-12-07"))
            .resolve(&tz())
            .unwrap();
        let doc = build_export(&days, &tz(), &DayRecords::default(), &policy, &options());
        assert_eq!(doc.privacy.title_mode, v1::TitleMode::Redacted);
        assert_eq!(
            doc.privacy.enabled_rules,
            v1::RuleCounts {
                exclude: 1,
                redact_title: 0
            }
        );
        let json = serde_json::to_string(&doc).unwrap();
        assert!(!json.contains("KeePass") && !json.contains("Client X"));
    }

    #[test]
    fn dst_days_carry_their_offsets_and_lengths() {
        let berlin = chrono_tz::Europe::Berlin;
        let days = DateRange::new(date("2026-10-24"), date("2026-10-25"))
            .unwrap()
            .resolve(&berlin)
            .unwrap();
        let doc = build_export(
            &days,
            &berlin,
            &DayRecords::default(),
            &PrivacyPolicy::default(),
            &options(),
        );
        let autumn = &doc.days[1];
        assert_eq!(autumn.utc_offset_at_start, "+02:00");
        assert_eq!(autumn.utc_offset_at_end, "+01:00");
        assert_eq!(autumn.end - autumn.start, TimeDelta::hours(25));
        assert_eq!(doc.days[0].utc_offset_at_end, "+02:00");
    }
}
