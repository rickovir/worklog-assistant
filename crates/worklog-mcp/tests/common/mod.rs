//! Shared fixtures: temporary databases only (the live database is never opened).
//!
//! [`seeded_db`] holds four local dates in `Asia/Jakarta` (UTC+7), one per review state,
//! and plants sentinels: text that must never reach a response, or only under a flag.
#![allow(dead_code, reason = "each test file uses a part of the fixtures")]

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use chrono::{DateTime, NaiveDate, Offset, TimeDelta, TimeZone, Utc};
use rusqlite::{Connection, types::ValueRef};
use serde::Serialize;
use tempfile::TempDir;
use worklog_core::{
    ActivityDetails, ActivityStore, MatchKind, NewSegment, PrivacyAction, PrivacyRule,
    SegmentUpdate, SessionStatus, TitleState, local_day_bounds,
};
use worklog_correlation::{ActivityCategory, AllocationId, RowRef, Slice, UnobservedRange};
use worklog_credentials::{CredentialName, CredentialProvider};
use worklog_evidence::{
    Actor, ApprovalAttributes, ApprovalSource, Body, ChangeRequestAttributes, ChangeRequestState,
    CloneSighting, CommitAttributes, CommitFacts, CommitSha, Email, EmailIdentity,
    EvidenceAttributes, EvidenceItem, EvidenceRevision, EvidenceUrl, FileChange, GitLabApprovalKey,
    GitLabInstance, HostedProvider, HostedRepository, IdentitySet, IdentitySource, LocalClone,
    OtherPerson, ProjectId, ProviderAccount, RemoteRepository, RemoteRepositoryKey, RepositoryRef,
    RequestedReviewer, ReviewCommentAttributes, RevisionDraft,
};
use worklog_exporter::{DateRange, ExportOptions};
use worklog_mcp::{ExposedDocument, Exposure, Source, expose};
use worklog_storage::{
    EntryFields, NewEvidenceSource, OpenMode, ReviewDay, SqliteStore, StoreOptions,
};

/// The zone of every fixture.
pub const TZ: chrono_tz::Tz = chrono_tz::Asia::Jakarta;

pub fn utc(s: &str) -> DateTime<Utc> {
    s.parse().unwrap()
}

pub fn date(s: &str) -> NaiveDate {
    s.parse().unwrap()
}

pub fn options() -> ExportOptions {
    ExportOptions {
        time_zone_name: Some("Asia/Jakarta".into()),
        gap_threshold: TimeDelta::minutes(5),
        generated_at: utc("2026-12-11T00:00:00Z"),
        generator_version: "test".into(),
    }
}

pub fn json<T: Serialize>(value: &T) -> String {
    serde_json::to_string(value).unwrap()
}

/// A database file in its own temporary folder.
#[derive(Debug)]
pub struct Db {
    pub dir: TempDir,
    pub path: PathBuf,
}

/// A migrated database without data.
pub fn empty_db() -> Db {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("worklog.db");
    drop(SqliteStore::open(&path, OpenMode::ReadWriteMigrate, StoreOptions::default()).unwrap());
    Db { dir, path }
}

/// Reads `start..=end` through the server's [`Source`] and applies `exposure`.
pub fn read(db: &Db, exposure: Exposure, start: &str, end: &str) -> ExposedDocument {
    let source = Source::new(db.path.clone(), exposure);
    let range = DateRange::new(date(start), date(end)).unwrap();
    expose(source.read(range, &TZ, &options()).unwrap(), exposure)
}

// ----- sentinels ---------------------------------------------------------------------------

/// Window titles: present exactly when the app's mode is `full` and titles are exposed.
pub const TITLE_SENTINELS: &[&str] = &["SENTINEL-TITLE"];
/// Your notes on approved entries: present unless `--exclude-notes`.
pub const NOTE_SENTINELS: &[&str] = &["SENTINEL-NOTE"];
/// Development activity that may be shown with `--include-development-activity`.
pub const ACTIVITY_VISIBLE: &[&str] = &["PROJ-881", "team/worklog", "c0ffee1", "Update CI cache"];
/// Never in any response, whatever the flags.
pub const NEVER: &[&str] = &[
    // Paths, process ids, excluded apps and rule patterns.
    "SentinelTools",
    "\"pid\"",
    "executablePath",
    "secretvault",
    "SENTINEL-VAULT",
    // Project descriptions and draft notes.
    "SENTINEL-PROJECT-DESCRIPTION",
    "SENTINEL-DRAFT",
    // Stage 12: the GitLab host and URLs, bodies, file paths, clone folders, full SHAs,
    // stored uids, discussion ids, other people and your own identity.
    "sentinel-host",
    "https://",
    "merge_requests/",
    "gitlab:",
    "git:commit",
    "SENTINEL-BODY",
    "sentinel-path",
    "sentinel-folder",
    "c0ffee12",
    "9f8e7d6c5b4a",
    "sentinel-colleague",
    "sentinel-maintainer",
    "Sentinel Myname",
    "me@sentinel",
    "sentinel-mylogin",
];

/// Asserts that `text` holds none of [`NEVER`] (case-insensitively).
pub fn assert_never_leaks(text: &str) {
    let lower = text.to_lowercase();
    for leaked in NEVER {
        assert!(!lower.contains(&leaked.to_lowercase()), "{leaked} leaked");
    }
}

pub fn contains_any(text: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| text.contains(n))
}

pub fn contains_all(text: &str, needles: &[&str]) -> bool {
    needles.iter().all(|n| text.contains(n))
}

// ----- the seeded database -----------------------------------------------------------------

const GITLAB: &str = "https://scm.sentinel-host.example";
const TEAM_REPO: &str = "https://scm.sentinel-host.example/team/worklog";
const SHA: &str = "c0ffee1234567890c0ffee1234567890c0ffee12";

fn details(name: &str, title: &str) -> ActivityDetails {
    ActivityDetails {
        pid: Some(4_242),
        process_name: Some(name.into()),
        executable_path: Some(format!(r"C:\SentinelTools\{name}")),
        window_title: Some(title.into()),
        title_state: TitleState::Full,
    }
}

/// A stopped session with one activity per `(start, process, title)`, ending at `end`.
fn session(store: &mut SqliteStore, rows: &[(&str, &str, &str)], end: &str) {
    let first = rows.first().map_or(end, |r| r.0);
    let session = store.start_session(utc(first)).unwrap();
    let mut open = None;
    for (at, name, title) in rows {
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
            utc(end),
            SessionStatus::Stopped,
            open.map(|o| (o, utc(end))),
        )
        .unwrap();
}

fn review_day(day: &str) -> ReviewDay {
    let window = local_day_bounds(date(day), &TZ).unwrap();
    ReviewDay {
        day: window,
        time_zone: "Asia/Jakarta".into(),
        utc_offset_minutes: TZ
            .offset_from_utc_datetime(&window.start.naive_utc())
            .fix()
            .local_minus_utc()
            / 60,
        gap_threshold: TimeDelta::minutes(5),
        live: None,
        now: utc("2026-12-11T00:00:00Z"),
    }
}

/// The activity row of `process` on `day`.
fn row(store: &SqliteStore, day: &ReviewDay, process: &str) -> Slice {
    let rows = store
        .export_snapshot(day.day.start, day.day.end)
        .unwrap()
        .records
        .activities;
    let row = rows
        .iter()
        .find(|r| r.details.process_name.as_deref() == Some(process))
        .unwrap();
    Slice {
        source: RowRef::Activity(row.id),
        start: row.started_at,
        end: row.ended_at,
    }
}

fn entry(
    store: &mut SqliteStore,
    day: &ReviewDay,
    process: &str,
    project: Option<ProjectId>,
    category: ActivityCategory,
    note: Option<&str>,
) -> AllocationId {
    let slice = row(store, day, process);
    store
        .allocate_ranges(
            day,
            &[slice],
            &EntryFields {
                project,
                category: Some(category),
                note: note.map(str::to_owned),
            },
        )
        .unwrap()
}

/// Four dates, one per review state:
/// - 2026-12-07 `inProgress`: Code, an excluded vault and Teams; an approved entry with
///   a note, an approved unobserved entry with a note, a draft with a note; your
///   GitLab and Git activity (none linked to an entry).
/// - 2026-12-08 `notReviewed`: tracked, no entries.
/// - 2026-12-09 `noActivity`.
/// - 2026-12-10 `reviewed`: two approved entries, no draft.
pub fn seeded_db() -> Db {
    let db = empty_db();
    let mut store = SqliteStore::open(
        &db.path,
        OpenMode::ReadWriteMigrate,
        StoreOptions::default(),
    )
    .unwrap();
    let now = utc("2026-12-11T00:00:00Z");

    // 2026-12-07, 09:00–09:30 local.
    session(
        &mut store,
        &[
            (
                "2026-12-07T02:00:00Z",
                "Code.exe",
                "SENTINEL-TITLE main.rs - worklog",
            ),
            (
                "2026-12-07T02:10:00Z",
                "SecretVault.exe",
                "SENTINEL-VAULT payroll",
            ),
            (
                "2026-12-07T02:20:00Z",
                "Teams.exe",
                "SENTINEL-TITLE standup",
            ),
        ],
        "2026-12-07T02:30:00Z",
    );
    // 2026-12-08, 10:00–10:20 local.
    session(
        &mut store,
        &[("2026-12-08T03:00:00Z", "Code.exe", "SENTINEL-TITLE lib.rs")],
        "2026-12-08T03:20:00Z",
    );
    // 2026-12-10, 09:00–09:40 local.
    session(
        &mut store,
        &[
            (
                "2026-12-10T02:00:00Z",
                "Code.exe",
                "SENTINEL-TITLE review.rs",
            ),
            ("2026-12-10T02:20:00Z", "firefox.exe", "SENTINEL-TITLE docs"),
        ],
        "2026-12-10T02:40:00Z",
    );
    store
        .add_privacy_rule(
            &PrivacyRule::new(
                MatchKind::ProcessName,
                "secretvault",
                PrivacyAction::Exclude,
            )
            .unwrap(),
            now,
        )
        .unwrap();

    let worklog = store
        .create_project_with("Worklog", Some("SENTINEL-PROJECT-DESCRIPTION"), now)
        .unwrap();
    store.create_project_with("Unused", None, now).unwrap();

    let d7 = review_day("2026-12-07");
    let observed = entry(
        &mut store,
        &d7,
        "Code.exe",
        Some(worklog),
        ActivityCategory::Development,
        Some("SENTINEL-NOTE export command"),
    );
    let added = store
        .add_unobserved_time(
            &d7,
            UnobservedRange {
                start: utc("2026-12-07T05:00:00Z"),
                end: utc("2026-12-07T05:30:00Z"),
            },
            &EntryFields {
                project: None,
                category: Some(ActivityCategory::MeetingDiscussion),
                note: Some("SENTINEL-NOTE planning call".into()),
            },
        )
        .unwrap();
    entry(
        &mut store,
        &d7,
        "Teams.exe",
        None,
        ActivityCategory::MeetingDiscussion,
        Some("SENTINEL-DRAFT standup"),
    );

    let d10 = review_day("2026-12-10");
    let review = entry(
        &mut store,
        &d10,
        "Code.exe",
        Some(worklog),
        ActivityCategory::ReviewTesting,
        Some("SENTINEL-NOTE review"),
    );
    let docs = entry(
        &mut store,
        &d10,
        "firefox.exe",
        None,
        ActivityCategory::Development,
        None,
    );
    store
        .approve_allocations(&[observed, added, review, docs], now)
        .unwrap();

    seed_activity(&mut store, now);
    db
}

fn identities() -> IdentitySet {
    IdentitySet::new(vec![EmailIdentity {
        email: Email::parse("me@sentinel.example").unwrap(),
        source: IdentitySource::GlobalGitConfig,
        enabled: true,
    }])
}

fn body(text: &str) -> Option<Body> {
    Some(Body::try_from(text.to_owned()).unwrap())
}

fn colleague() -> Actor {
    Actor::Other(OtherPerson::new(Some("sentinel-colleague"), Some(99)).unwrap())
}

fn team_repo() -> RepositoryRef {
    RepositoryRef::Remote(RemoteRepositoryKey::from_remote_url(TEAM_REPO).unwrap())
}

fn merge_request(
    gitlab: &GitLabInstance,
    id: u64,
    number: u64,
    title: &str,
    actor: Actor,
) -> EvidenceRevision {
    let mine = actor == Actor::Me;
    EvidenceRevision::new(
        EvidenceItem::gitlab_merge_request(gitlab, id),
        RevisionDraft {
            occurred_at: utc("2026-12-07T02:40:00Z"),
            repository: Some(team_repo()),
            url: Some(
                EvidenceUrl::parse(&format!("{TEAM_REPO}/-/merge_requests/{number}")).unwrap(),
            ),
            actor,
            attributes: EvidenceAttributes::ChangeRequest(ChangeRequestAttributes {
                number,
                title: title.into(),
                state: ChangeRequestState::Open,
                draft: false,
                created_at: utc("2026-12-07T02:40:00Z"),
                updated_at: utc("2026-12-07T03:00:00Z"),
                closed_at: None,
                merged_at: None,
                source_repository: None,
                source_branch: if mine {
                    "feature/PROJ-881-export".into()
                } else {
                    "ci-cache".into()
                },
                target_branch: "main".into(),
                requested_reviewers: vec![RequestedReviewer(colleague())],
                commits: vec![],
                commits_truncated: false,
                // Only your own request keeps its description.
                body: if mine {
                    body("SENTINEL-BODY merge request description")
                } else {
                    None
                },
            }),
        },
    )
    .unwrap()
}

/// Your events of 2026-12-07: a commit in a clone of the GitLab repository, your merge
/// request, your approval of a colleague's merge request and your comment.
fn seed_activity(store: &mut SqliteStore, now: DateTime<Utc>) {
    let gitlab = GitLabInstance::from_base_url(GITLAB).unwrap();
    let source = store
        .add_evidence_source(
            &NewEvidenceSource::gitlab(
                &gitlab,
                ProviderAccount {
                    user_id: 42,
                    login: "sentinel-mylogin".into(),
                },
                CredentialName::new(CredentialProvider::GitLab, "scm").unwrap(),
            ),
            now,
        )
        .unwrap();
    let run = store.start_sync_run(source, now).unwrap();
    let key = RemoteRepositoryKey::from_remote_url(TEAM_REPO).unwrap();
    store
        .upsert_remote_repository(
            &RemoteRepository::hosted(
                key.clone(),
                HostedRepository {
                    provider: HostedProvider::GitLab,
                    instance: gitlab.key().to_owned(),
                    provider_id: 7,
                    fork_parent: None,
                },
            )
            .unwrap(),
            now,
        )
        .unwrap();

    let theirs = merge_request(&gitlab, 12, 143, "Update CI cache", colleague());
    let mine = merge_request(
        &gitlab,
        11,
        142,
        "PROJ-881 Export development activity",
        Actor::Me,
    );
    let approval = EvidenceRevision::new(
        EvidenceItem::gitlab_approval(&gitlab, 12, 42, GitLabApprovalKey::Note(502)),
        RevisionDraft {
            occurred_at: utc("2026-12-07T03:10:00Z"),
            repository: Some(team_repo()),
            url: None,
            actor: Actor::Me,
            attributes: EvidenceAttributes::Approval(ApprovalAttributes {
                change_request: theirs.item().uid().clone(),
                source: ApprovalSource::SystemNote { note_id: 502 },
            }),
        },
    )
    .unwrap();
    let comment = EvidenceRevision::new(
        EvidenceItem::gitlab_note(&gitlab, 501),
        RevisionDraft {
            occurred_at: utc("2026-12-07T03:20:00Z"),
            repository: Some(team_repo()),
            url: Some(
                EvidenceUrl::parse(&format!("{TEAM_REPO}/-/merge_requests/142#note_501")).unwrap(),
            ),
            actor: Actor::Me,
            attributes: EvidenceAttributes::ReviewComment(ReviewCommentAttributes {
                change_request: mine.item().uid().clone(),
                review: None,
                in_reply_to: None,
                discussion: Some("9f8e7d6c5b4a39281706f5e4d3c2b1a098765432".into()),
                path: Some("crates/sentinel-path/src/comment.rs".into()),
                line: Some(12),
                updated_at: None,
                body: body("SENTINEL-BODY comment text"),
            }),
        },
    )
    .unwrap();
    for revision in [&theirs, &mine, &approval, &comment] {
        store.record_evidence(source, run, revision, now).unwrap();
    }

    let git = store
        .add_evidence_source(&NewEvidenceSource::local_git(), now)
        .unwrap();
    let git_run = store.start_sync_run(git, now).unwrap();
    let clone = LocalClone::new(
        r"C:\sentinel-folder\worklog",
        r"C:\sentinel-folder\worklog\.git",
        BTreeSet::new(),
        BTreeMap::from([("origin".to_owned(), key)]),
    )
    .unwrap();
    store.upsert_local_clone(&clone, now).unwrap();
    let at = utc("2026-12-07T02:05:00Z");
    let sha = CommitSha::parse(SHA).unwrap();
    let facts = CommitFacts {
        author_email: "me@sentinel.example".into(),
        author_name: "Sentinel Myname".into(),
        committer_email: "sentinel-maintainer@example.com".into(),
        committer_name: "A sentinel-maintainer".into(),
        parents: vec![],
        authored_at: at,
        committed_at: at,
        subject: "PROJ-881 Serve activity over MCP".into(),
        body: body("SENTINEL-BODY commit body"),
        files: vec![FileChange {
            path: "crates/sentinel-path/src/lib.rs".into(),
            lines_added: Some(12),
            lines_removed: Some(3),
        }],
    };
    let commit = EvidenceRevision::new(
        EvidenceItem::commit(&sha),
        RevisionDraft {
            occurred_at: at,
            repository: None,
            url: None,
            actor: Actor::Me,
            attributes: EvidenceAttributes::Commit(
                CommitAttributes::from_facts(&identities(), facts).unwrap(),
            ),
        },
    )
    .unwrap();
    store
        .record_commit(
            git,
            git_run,
            &commit,
            &CloneSighting {
                commit: sha,
                clone: clone.id().clone(),
                ref_name: "refs/heads/main".into(),
                seen_at: now,
            },
        )
        .unwrap();
}

/// Sets the app's global title mode to redacted, as the Privacy settings do.
pub fn redact_titles(db: &Db) {
    let mut store = SqliteStore::open(
        &db.path,
        OpenMode::ReadWriteMigrate,
        StoreOptions::default(),
    )
    .unwrap();
    store
        .set_title_mode(worklog_core::TitleCaptureMode::Redacted)
        .unwrap();
}

// ----- looking at the database from outside ------------------------------------------------

/// Every row of every table, as text, plus the schema version.
pub fn checksum(conn: &Connection) -> Vec<String> {
    let tables: Vec<String> = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let mut out = vec![format!(
        "user_version={}",
        conn.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
            .unwrap()
    )];
    for table in tables {
        let mut stmt = conn.prepare(&format!("SELECT * FROM \"{table}\"")).unwrap();
        let columns = stmt.column_count();
        let mut rows = stmt.query([]).unwrap();
        while let Some(row) = rows.next().unwrap() {
            let mut line = format!("{table}:");
            for i in 0..columns {
                let value = match row.get_ref(i).unwrap() {
                    ValueRef::Null => "null".to_owned(),
                    ValueRef::Integer(n) => n.to_string(),
                    ValueRef::Real(f) => f.to_string(),
                    ValueRef::Text(t) => String::from_utf8_lossy(t).into_owned(),
                    ValueRef::Blob(b) => format!("{b:?}"),
                };
                line.push_str(&value);
                line.push('|');
            }
            out.push(line);
        }
    }
    out
}

/// Changes when another connection commits.
pub fn data_version(conn: &Connection) -> i64 {
    conn.query_row("PRAGMA data_version", [], |r| r.get(0))
        .unwrap()
}

/// Makes the database look like one of another version of the app.
pub fn set_user_version(db: &Db, version: i64) {
    let conn = Connection::open(&db.path).unwrap();
    conn.pragma_update(None, "user_version", version).unwrap();
}
