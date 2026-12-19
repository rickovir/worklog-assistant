//! Made-up documents, tickets and plans. Every field of the document that must never be
//! sent holds a sentinel.
#![allow(dead_code, reason = "each test file uses a part of the fixtures")]

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Days, FixedOffset, NaiveDate, TimeDelta, Utc};
use worklog_drafting::{
    Confidence, DraftSource, Plan, PlanLine, PlanUnmatched, Ticket, TicketParent,
};
use worklog_exporter::{EntryOffsets, v1};

pub const SEC: i64 = 1_000;
pub const MIN: i64 = 60 * SEC;

pub fn utc(s: &str) -> DateTime<Utc> {
    s.parse().unwrap()
}

pub fn date(s: &str) -> NaiveDate {
    s.parse().unwrap()
}

pub fn hours(h: i32) -> FixedOffset {
    FixedOffset::east_opt(h * 3600).unwrap()
}

/// An approved entry of `active`, `idle` and `added` milliseconds from `start` on.
pub fn entry(id: i64, start: &str, active: i64, idle: i64, added: i64) -> v1::Entry {
    let mut at = utc(start);
    let mut ranges = Vec::new();
    for (range_type, ms) in [
        (v1::RangeType::Activity, active),
        (v1::RangeType::Idle, idle),
        (v1::RangeType::Unobserved, added),
    ] {
        if ms > 0 {
            let end = at + TimeDelta::milliseconds(ms);
            ranges.push(v1::EntryRange {
                range_type,
                session_id: (range_type != v1::RangeType::Unobserved).then_some(7),
                start: at,
                end,
                duration_ms: ms,
            });
            at = end;
        }
    }
    v1::Entry {
        id,
        kind: if added > 0 {
            v1::EntryKind::Unobserved
        } else {
            v1::EntryKind::Observed
        },
        origin: v1::EntryOrigin::Manual,
        project_id: None,
        category: None,
        note: None,
        approved_at: utc("2026-01-09T00:00:00Z"),
        observed_active_ms: active,
        observed_idle_ms: idle,
        unobserved_ms: added,
        ranges,
        evidence: BTreeMap::new(),
        activity_ids: Some(Vec::new()),
        ticket_keys: Some(Vec::new()),
        changes: Vec::new(),
    }
}

pub trait EntryExt {
    fn note(self, note: &str) -> Self;
    fn keys(self, keys: &[&str]) -> Self;
    fn about(self, project: i64, category: v1::Category) -> Self;
}

impl EntryExt for v1::Entry {
    fn note(mut self, note: &str) -> Self {
        self.note = Some(note.into());
        self
    }
    fn keys(mut self, keys: &[&str]) -> Self {
        self.ticket_keys = Some(keys.iter().map(|&k| k.to_owned()).collect());
        self
    }
    fn about(mut self, project: i64, category: v1::Category) -> Self {
        self.project_id = Some(project);
        self.category = Some(category);
        self
    }
}

pub fn event(
    id: &str,
    kind: &str,
    title: &str,
    branch: Option<&str>,
    entries: &[i64],
) -> v1::ActivityEvent {
    v1::ActivityEvent {
        id: format!("SENTINEL-EVENT-{id}"),
        kind: kind.into(),
        repository_id: Some("SENTINEL-REPO".into()),
        occurred_at: utc("2026-01-05T02:30:00Z"),
        action: v1::ActivityAction::Committed,
        number: Some(987_654),
        title: Some(title.into()),
        state: Some("SENTINEL-STATE".into()),
        source_branch: branch.map(str::to_owned),
        target_branch: Some("SENTINEL-TARGET".into()),
        short_sha: Some("SENTINEL-SHA".into()),
        lines_added: Some(987_654),
        lines_removed: Some(987_654),
        ticket_keys: Vec::new(),
        project_id: Some(3),
        entry_ids: entries.to_vec(),
    }
}

/// A document with one day per item, from `first` on, sentinels included.
pub fn document(first: &str, days: Vec<Vec<v1::Entry>>) -> v1::ExportDocument {
    let first = date(first);
    let at = utc("2026-01-09T00:00:00Z");
    let last = first + Days::new(days.len() as u64 - 1);
    v1::ExportDocument {
        schema: v1::SCHEMA_ID.into(),
        schema_version: v1::SCHEMA_VERSION_1_2.into(),
        generated_at: at,
        generator: v1::Generator {
            name: "SENTINEL-GENERATOR".into(),
            version: "SENTINEL-VERSION".into(),
        },
        range: v1::ExportRange {
            start_date: first,
            end_date: last,
            start: at,
            end: at,
            time_zone: v1::TimeZoneInfo {
                name: Some("SENTINEL-ZONE".into()),
                source: v1::TimeZoneSource::Os,
            },
        },
        privacy: v1::PrivacyInfo {
            applied_at: at,
            title_mode: v1::TitleMode::Full,
            enabled_rules: v1::RuleCounts {
                exclude: 0,
                redact_title: 0,
            },
            development_activity: Some(v1::DevelopmentActivityDetail::Details),
        },
        summary: v1::RangeSummary::default(),
        sessions: vec![v1::Session {
            id: 7,
            status: v1::SessionStatus::Stopped,
            started_at: at,
            ended_at: Some(at),
            recorded_until: at,
        }],
        projects: Some(vec![
            v1::Project {
                id: 3,
                name: "Demo Shop".into(),
                archived: false,
            },
            v1::Project {
                id: 4,
                name: "SENTINEL-UNUSED-PROJECT".into(),
                archived: false,
            },
        ]),
        repositories: Some(vec![v1::Repository {
            id: "SENTINEL-REPO".into(),
            provider: Some(v1::RepositoryProvider::Gitlab),
            path: Some("sentinel-group/sentinel-path".into()),
            project_id: Some(3),
        }]),
        days: days
            .into_iter()
            .enumerate()
            .map(|(i, approved)| day(first + Days::new(i as u64), approved))
            .collect(),
    }
}

fn day(date: NaiveDate, approved: Vec<v1::Entry>) -> v1::Day {
    let at = utc("2026-01-09T00:00:00Z");
    v1::Day {
        date,
        start: at,
        end: at,
        utc_offset_at_start: "SENTINEL-OFFSET".into(),
        utc_offset_at_end: "SENTINEL-OFFSET".into(),
        summary: v1::DaySummary::default(),
        sessions: vec![v1::DaySession {
            session_id: 7,
            start: at,
            end: at,
            starts_before_day: false,
            ends_after_day: false,
            active_ms: 987_654,
            idle_ms: 987_654,
        }],
        applications: vec![v1::Application {
            kind: v1::AppKind::Application,
            key: "sentinel-app.exe".into(),
            process_name: Some("SENTINEL-APP.exe".into()),
            active_ms: 987_654,
            activity_count: 1,
        }],
        timeline: vec![v1::TimelineEntry::Activity {
            session_id: 7,
            start: at,
            end: at,
            duration_ms: 987_654,
            app: v1::App {
                kind: v1::AppKind::Application,
                process_name: Some("SENTINEL-APP.exe".into()),
                title_state: v1::TitleState::Full,
                window_title: Some(
                    "SENTINEL-TITLE sentinel@example.com https://sentinel.atlassian.net \
                     ATATT-SENTINEL-TOKEN"
                        .into(),
                ),
            },
        }],
        activity: Some(Vec::new()),
        entries: Some(v1::DayEntries {
            summary: v1::EntriesSummary::default(),
            approved,
        }),
    }
}

/// Every entry of `document` at `offset`.
pub fn offsets(document: &v1::ExportDocument, offset: FixedOffset) -> EntryOffsets {
    document
        .days
        .iter()
        .filter_map(|d| d.entries.as_ref())
        .flat_map(|e| &e.approved)
        .map(|e| (e.id, offset))
        .collect()
}

pub fn ticket(key: &str, summary: &str) -> Ticket {
    Ticket {
        key: key.into(),
        summary: summary.into(),
        issue_type: Some("Task".into()),
        status: Some("In Progress".into()),
        parent: None,
    }
}

/// DEMO-12 (with a parent), DEMO-13 and DEMO-14.
pub fn tickets() -> Vec<Ticket> {
    let mut first = ticket("DEMO-12", "Cart total is rounded wrongly");
    first.parent = Some(TicketParent {
        key: "DEMO-1".into(),
        summary: "Checkout".into(),
    });
    vec![
        first,
        ticket("DEMO-13", "Weekly planning"),
        ticket("DEMO-14", "Upgrade the \"build\" image"),
    ]
}

/// One source at UTC+7 from 2026-01-05 on.
pub fn source(days: Vec<Vec<v1::Entry>>) -> DraftSource {
    let document = document("2026-01-05", days);
    DraftSource::new(&document, &offsets(&document, hours(7)), tickets()).unwrap()
}

pub fn line(ids: &[i64], key: &str, comment: &str) -> PlanLine {
    PlanLine {
        entry_ids: ids.to_vec(),
        ticket_key: key.into(),
        comment: comment.into(),
        confidence: Confidence::High,
        reason: "Fits".into(),
    }
}

pub fn plan(lines: Vec<PlanLine>, unmatched: &[(i64, &str)]) -> Plan {
    Plan {
        lines,
        unmatched: unmatched
            .iter()
            .map(|&(entry_id, reason)| PlanUnmatched {
                entry_id,
                reason: reason.into(),
            })
            .collect(),
    }
}

/// Asserts that every entry of `source` is in exactly one place.
pub fn assert_each_once(source: &DraftSource, draft: &worklog_drafting::Draft) {
    let mut places: Vec<i64> = draft
        .rows
        .iter()
        .flat_map(|r| r.entry_ids.iter().copied())
        .chain(draft.unmatched.iter().map(|u| u.entry_id))
        .collect();
    places.sort_unstable();
    let mut sent: Vec<i64> = source.entry_ids().collect();
    sent.sort_unstable();
    assert_eq!(places, sent);
    let rows: BTreeSet<_> = draft.rows.iter().map(|r| (r.date, &r.ticket_key)).collect();
    assert_eq!(rows.len(), draft.rows.len(), "one row per ticket per day");
}
