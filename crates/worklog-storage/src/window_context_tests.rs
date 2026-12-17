//! Window context resolution against a real (in-memory) store (ADR-0017): mappings,
//! aliases, privacy rules and manual assignments change the interpretation of past
//! activity; activity rows and evidence never change.

use chrono::{DateTime, Utc};
use rusqlite::types::Value;
use worklog_core::{
    ActivityDetails, ActivityId, ActivityStore, MatchKind, NewSegment, PrivacyAction, PrivacyRule,
    SegmentUpdate, SessionStatus, StoreError, TitleCaptureMode, TitleState,
};
use worklog_evidence::{
    AliasKind, ContextBasis, ContextResolution, ProjectAlias, ProjectId, RepositoryRef,
    UnresolvedReason,
};

use crate::evidence_tests::{at, clone_with, key};
use crate::store::SqliteStore;
use crate::window_context::ResolvedActivity;

const WORKLOG: &str = "https://github.com/acme/worklog-assistant";

fn details(process: &str, title: &str) -> ActivityDetails {
    ActivityDetails {
        pid: Some(7),
        process_name: Some(process.into()),
        executable_path: Some(format!(r"C:\Apps\{process}")),
        window_title: Some(title.into()),
        title_state: TitleState::Full,
    }
}

/// One stopped session with consecutive activities, one per `(process, title)`, each
/// five minutes long, starting at `start`. Returns the activity ids.
fn track(
    store: &mut SqliteStore,
    start: DateTime<Utc>,
    windows: &[(&str, &str)],
) -> Vec<ActivityId> {
    let session = store.start_session(start).unwrap();
    let mut prev = None;
    let mut t = start;
    for (process, title) in windows {
        prev = store
            .apply_update(&SegmentUpdate {
                session_id: session.id,
                heartbeat_at: t,
                extend: prev.map(|p| (p, t)),
                discard: None,
                open: Some((NewSegment::Activity(details(process, title)), t)),
            })
            .unwrap();
        t += chrono::TimeDelta::minutes(5);
    }
    store
        .finish_session(session.id, t, SessionStatus::Stopped, prev.map(|p| (p, t)))
        .unwrap();
    store
        .activities(session.id)
        .unwrap()
        .into_iter()
        .map(|a| a.id)
        .collect()
}

fn day(store: &SqliteStore) -> Vec<ResolvedActivity> {
    store
        .resolve_window_activities(at(0, 0), at(23, 59))
        .unwrap()
}

fn project_of(resolved: &ResolvedActivity) -> Option<ProjectId> {
    match &resolved.context.resolution {
        ContextResolution::Resolved { project, .. } => Some(*project),
        _ => None,
    }
}

fn projects(store: &SqliteStore) -> Vec<Option<ProjectId>> {
    day(store).iter().map(project_of).collect()
}

/// Every activity row and every evidence row, to prove resolution writes nothing there.
fn raw_snapshot(store: &SqliteStore) -> Vec<Vec<Value>> {
    let mut out = Vec::new();
    for table in [
        "activities",
        "tracking_sessions",
        "evidence_items",
        "evidence_revisions",
    ] {
        let mut stmt = store
            .conn
            .prepare(&format!("SELECT * FROM {table} ORDER BY 1"))
            .unwrap();
        let n = stmt.column_count();
        let rows = stmt
            .query_map([], |row| {
                (0..n)
                    .map(|i| row.get::<_, Value>(i))
                    .collect::<Result<Vec<_>, _>>()
            })
            .unwrap();
        for row in rows {
            out.push(row.unwrap());
        }
    }
    out
}

fn worklog_store() -> (SqliteStore, ProjectId, ProjectId) {
    let mut store = SqliteStore::open_in_memory().unwrap();
    store
        .upsert_local_clone(
            &clone_with(r"C:\src\worklog-assistant", &[("origin", WORKLOG)]),
            at(8, 0),
        )
        .unwrap();
    let alpha = store.create_project("Alpha", at(8, 0)).unwrap();
    let beta = store.create_project("Beta", at(8, 0)).unwrap();
    (store, alpha, beta)
}

#[test]
fn activity_resolves_through_the_stored_repository_link() {
    let (mut store, alpha, _) = worklog_store();
    store
        .link_project_repository(alpha, &RepositoryRef::Remote(key(WORKLOG)), at(8, 0))
        .unwrap();
    track(
        &mut store,
        at(9, 0),
        &[
            (
                "Code.exe",
                "context.rs - worklog-assistant - Visual Studio Code",
            ),
            ("Slack.exe", "general - Slack"),
        ],
    );
    let resolved = day(&store);
    assert_eq!(project_of(&resolved[0]), Some(alpha));
    assert_eq!(
        resolved[1].context.resolution,
        ContextResolution::Unresolved {
            reason: UnresolvedReason::NoMatch
        }
    );
}

#[test]
fn neighbouring_activity_is_never_assigned_by_timing() {
    let (mut store, alpha, _) = worklog_store();
    store
        .link_project_repository(alpha, &RepositoryRef::Remote(key(WORKLOG)), at(8, 0))
        .unwrap();
    // A browser window between two resolved editor windows stays unresolved.
    track(
        &mut store,
        at(9, 0),
        &[
            ("Code.exe", "worklog-assistant - Visual Studio Code"),
            ("chrome.exe", "Stack Overflow - Google Chrome"),
            ("Code.exe", "worklog-assistant - Visual Studio Code"),
        ],
    );
    assert_eq!(projects(&store), vec![Some(alpha), None, Some(alpha)]);
}

#[test]
fn changing_links_and_aliases_re_resolves_past_activity_without_writing_it() {
    let (mut store, alpha, beta) = worklog_store();
    track(
        &mut store,
        at(9, 0),
        &[
            ("Code.exe", "worklog-assistant - Visual Studio Code"),
            ("EXCEL.EXE", "Quarterly Planning.xlsx - Excel"),
        ],
    );
    let before = raw_snapshot(&store);
    assert_eq!(projects(&store), vec![None, None]);
    assert!(matches!(
        &day(&store)[0].context.resolution,
        ContextResolution::Unresolved {
            reason: UnresolvedReason::RepositoryNotInProject { .. }
        }
    ));

    let repository = RepositoryRef::Remote(key(WORKLOG));
    store
        .link_project_repository(alpha, &repository, at(10, 0))
        .unwrap();
    let keyword = store
        .add_project_alias(
            beta,
            &ProjectAlias::new(AliasKind::TitleKeyword, "quarterly planning").unwrap(),
            at(10, 0),
        )
        .unwrap();
    assert_eq!(projects(&store), vec![Some(alpha), Some(beta)]);

    store.unlink_project_repository(alpha, &repository).unwrap();
    store
        .link_project_repository(beta, &repository, at(11, 0))
        .unwrap();
    store.remove_project_alias(keyword).unwrap();
    assert_eq!(projects(&store), vec![Some(beta), None]);

    assert_eq!(raw_snapshot(&store), before);
}

#[test]
fn archived_projects_keep_their_links_but_their_keywords_stop_matching() {
    let (mut store, alpha, beta) = worklog_store();
    store
        .link_project_repository(alpha, &RepositoryRef::Remote(key(WORKLOG)), at(8, 0))
        .unwrap();
    store
        .add_project_alias(
            beta,
            &ProjectAlias::new(AliasKind::TitleKeyword, "roadmap").unwrap(),
            at(8, 0),
        )
        .unwrap();
    track(
        &mut store,
        at(9, 0),
        &[
            ("Code.exe", "worklog-assistant - Visual Studio Code"),
            ("WINWORD.EXE", "Roadmap.docx - Word"),
        ],
    );
    assert_eq!(projects(&store), vec![Some(alpha), Some(beta)]);
    store.set_project_archived(alpha, true, at(10, 0)).unwrap();
    store.set_project_archived(beta, true, at(10, 0)).unwrap();
    assert_eq!(projects(&store), vec![Some(alpha), None]);
}

#[test]
fn privacy_rules_are_applied_before_resolution_and_follow_rule_changes() {
    let (mut store, alpha, _) = worklog_store();
    store
        .link_project_repository(alpha, &RepositoryRef::Remote(key(WORKLOG)), at(8, 0))
        .unwrap();
    track(
        &mut store,
        at(9, 0),
        &[("Code.exe", "worklog-assistant - Visual Studio Code")],
    );
    let before = raw_snapshot(&store);
    assert_eq!(projects(&store), vec![Some(alpha)]);

    let rule = store
        .add_privacy_rule(
            &PrivacyRule::new(MatchKind::ProcessName, "Code", PrivacyAction::Exclude).unwrap(),
            at(10, 0),
        )
        .unwrap();
    let resolved = day(&store);
    assert_eq!(
        resolved[0].context.resolution,
        ContextResolution::Unresolved {
            reason: UnresolvedReason::Excluded
        }
    );
    // The returned activity is the filtered one.
    assert_eq!(resolved[0].activity.details.window_title, None);
    assert_eq!(resolved[0].activity.details.process_name, None);

    store
        .set_privacy_rule_enabled(rule.id.unwrap(), false)
        .unwrap();
    store.set_title_mode(TitleCaptureMode::Redacted).unwrap();
    assert_eq!(
        day(&store)[0].context.resolution,
        ContextResolution::Unresolved {
            reason: UnresolvedReason::TitleRedacted
        }
    );
    store.set_title_mode(TitleCaptureMode::Full).unwrap();
    assert_eq!(projects(&store), vec![Some(alpha)]);
    assert_eq!(raw_snapshot(&store), before);
}

#[test]
fn excluded_repositories_and_clones_are_never_candidates() {
    let (mut store, alpha, _) = worklog_store();
    store
        .link_project_repository(alpha, &RepositoryRef::Remote(key(WORKLOG)), at(8, 0))
        .unwrap();
    track(
        &mut store,
        at(9, 0),
        &[("Code.exe", "worklog-assistant - Visual Studio Code")],
    );
    store
        .exclude_remote_repository(&key(WORKLOG), at(10, 0))
        .unwrap();
    assert_eq!(projects(&store), vec![None]);
}

#[test]
fn a_manual_assignment_wins_and_can_be_cleared() {
    let (mut store, alpha, beta) = worklog_store();
    store
        .link_project_repository(alpha, &RepositoryRef::Remote(key(WORKLOG)), at(8, 0))
        .unwrap();
    let ids = track(
        &mut store,
        at(9, 0),
        &[
            ("Code.exe", "worklog-assistant - Visual Studio Code"),
            ("chrome.exe", "Design review - Google Chrome"),
        ],
    );
    let before = raw_snapshot(&store);
    store.set_activity_project(ids[0], beta, at(10, 0)).unwrap();
    store
        .set_activity_project(ids[1], alpha, at(10, 0))
        .unwrap();
    let resolved = day(&store);
    assert_eq!(
        resolved[0].context.resolution,
        ContextResolution::Resolved {
            project: beta,
            basis: ContextBasis::ManualAssignment
        }
    );
    assert_eq!(project_of(&resolved[1]), Some(alpha));
    // Re-assigning replaces; clearing falls back to the rules.
    store.set_activity_project(ids[1], beta, at(10, 5)).unwrap();
    assert_eq!(projects(&store), vec![Some(beta), Some(beta)]);
    store.clear_activity_project(ids[0]).unwrap();
    store.clear_activity_project(ids[1]).unwrap();
    assert_eq!(projects(&store), vec![Some(alpha), None]);
    assert_eq!(raw_snapshot(&store), before);
}

#[test]
fn manual_assignment_needs_an_existing_activity_and_project() {
    let (mut store, alpha, _) = worklog_store();
    let ids = track(&mut store, at(9, 0), &[("Code.exe", "x")]);
    assert!(matches!(
        store.set_activity_project(ActivityId(999), alpha, at(10, 0)),
        Err(StoreError::NotFound {
            entity: "activity",
            ..
        })
    ));
    assert!(matches!(
        store.set_activity_project(ids[0], ProjectId(999), at(10, 0)),
        Err(StoreError::NotFound {
            entity: "project",
            ..
        })
    ));
}

#[test]
fn deleting_a_project_removes_its_manual_assignments_only() {
    let (mut store, alpha, _) = worklog_store();
    let ids = track(
        &mut store,
        at(9, 0),
        &[("chrome.exe", "Design review - Google Chrome")],
    );
    store
        .set_activity_project(ids[0], alpha, at(10, 0))
        .unwrap();
    let before = raw_snapshot(&store);
    store.delete_project(alpha).unwrap();
    assert!(store.activity_project_overrides().unwrap().is_empty());
    assert_eq!(projects(&store), vec![None]);
    assert_eq!(raw_snapshot(&store), before);
}

#[test]
fn shared_keywords_stay_ambiguous_in_the_store() {
    let (mut store, alpha, beta) = worklog_store();
    for project in [alpha, beta] {
        store
            .add_project_alias(
                project,
                &ProjectAlias::new(AliasKind::TitleKeyword, "onboarding").unwrap(),
                at(8, 0),
            )
            .unwrap();
    }
    track(
        &mut store,
        at(9, 0),
        &[("WINWORD.EXE", "Onboarding.docx - Word")],
    );
    assert!(matches!(
        day(&store)[0].context.resolution,
        ContextResolution::Ambiguous { .. }
    ));
}

#[test]
fn resolution_reads_only_and_works_on_a_read_only_connection() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("worklog.db");
    {
        let mut store = SqliteStore::open(
            &path,
            crate::OpenMode::ReadWriteMigrate,
            crate::StoreOptions::default(),
        )
        .unwrap();
        let alpha = store.create_project("Alpha", at(8, 0)).unwrap();
        store
            .upsert_local_clone(
                &clone_with(r"C:\src\worklog-assistant", &[("origin", WORKLOG)]),
                at(8, 0),
            )
            .unwrap();
        store
            .link_project_repository(alpha, &RepositoryRef::Remote(key(WORKLOG)), at(8, 0))
            .unwrap();
        track(&mut store, at(9, 0), &[("Code.exe", "worklog-assistant")]);
    }
    let reader = SqliteStore::open(
        &path,
        crate::OpenMode::ReadOnly,
        crate::StoreOptions::default(),
    )
    .unwrap();
    assert_eq!(projects(&reader).len(), 1);
    assert!(projects(&reader)[0].is_some());
}
