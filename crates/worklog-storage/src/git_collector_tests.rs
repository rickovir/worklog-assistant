//! Local Git collector configuration and status (migration 0004).

use chrono::{DateTime, TimeZone, Utc};
use worklog_core::StoreError;
use worklog_evidence::{Email, IdentitySource, LocalCloneId, RetentionSettings};

use crate::git_collector::{GitRepositoryState, GitRepositoryStatus, HeadState};
use crate::store::SqliteStore;

fn at(minute: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 8, 9, minute, 0)
        .single()
        .unwrap()
}

fn email(text: &str) -> Email {
    Email::parse(text).unwrap()
}

fn repo_source() -> IdentitySource {
    IdentitySource::RepositoryGitConfig {
        clone: LocalCloneId::from_worktree_path("C:\\src\\app").unwrap(),
    }
}

#[test]
fn scan_roots_and_manual_repositories_compare_paths_case_insensitively() {
    let mut store = SqliteStore::open_in_memory().unwrap();
    assert!(store.add_git_scan_root("C:\\Src", at(0)).unwrap());
    assert!(
        !store.add_git_scan_root("c:/src/", at(1)).unwrap(),
        "same folder"
    );
    assert_eq!(store.git_scan_roots().unwrap()[0].path, "C:\\Src");
    assert!(store.remove_git_scan_root("c:\\SRC").unwrap());
    assert!(store.git_scan_roots().unwrap().is_empty());
    assert!(store.add_git_scan_root("   ", at(2)).is_err());

    assert!(
        store
            .add_manual_git_repository("D:\\work\\app", at(0))
            .unwrap()
    );
    assert_eq!(store.manual_git_repositories().unwrap().len(), 1);
    assert!(store.remove_manual_git_repository("d:/work/app").unwrap());
}

#[test]
fn identity_defaults_depend_on_where_the_address_came_from() {
    let mut store = SqliteStore::open_in_memory().unwrap();
    let added = store
        .add_git_identities(
            &[
                (email("me@home.test"), IdentitySource::GlobalGitConfig),
                (email("Placeholder@Test.com"), repo_source()),
                (email("me@manual.test"), IdentitySource::Manual),
            ],
            at(0),
        )
        .unwrap();
    assert_eq!(added, 3);
    let enabled: Vec<(String, bool)> = store
        .git_identities()
        .unwrap()
        .into_iter()
        .map(|i| (i.email.as_str().to_owned(), i.enabled))
        .collect();
    assert_eq!(
        enabled,
        [
            ("me@home.test".to_owned(), true),
            ("me@manual.test".to_owned(), true),
            ("placeholder@test.com".to_owned(), false),
        ]
    );
    let set = store.git_identity_set().unwrap();
    assert_eq!(
        set.classify_author("placeholder@test.com"),
        worklog_evidence::Authorship::OtherAuthored
    );

    // Adding it yourself switches it on and keeps both sources.
    store
        .add_git_identities(
            &[(email("placeholder@test.com"), IdentitySource::Manual)],
            at(1),
        )
        .unwrap();
    let identity = store
        .git_identities()
        .unwrap()
        .into_iter()
        .find(|i| i.email.as_str() == "placeholder@test.com")
        .unwrap();
    assert!(identity.enabled);
    assert_eq!(identity.sources.len(), 2);
    assert!(!identity.is_user_added());

    // Rediscovery keeps a setting you chose.
    let home = email("me@home.test");
    store.set_git_identity_enabled(&home, false, at(2)).unwrap();
    store
        .add_git_identities(&[(home.clone(), IdentitySource::GlobalGitConfig)], at(3))
        .unwrap();
    assert!(
        !store
            .git_identities()
            .unwrap()
            .iter()
            .any(|i| i.email == home && i.enabled)
    );
}

#[test]
fn removing_an_identity_keeps_what_was_discovered() {
    let mut store = SqliteStore::open_in_memory().unwrap();
    let both = email("me@both.test");
    let manual = email("me@manual.test");
    store
        .add_git_identities(
            &[
                (both.clone(), IdentitySource::GlobalGitConfig),
                (both.clone(), IdentitySource::Manual),
                (manual.clone(), IdentitySource::GitHubNoReply),
            ],
            at(0),
        )
        .unwrap();
    assert!(
        store.remove_git_identity(&manual, at(1)).unwrap(),
        "deleted"
    );
    assert!(!store.remove_git_identity(&both, at(1)).unwrap(), "kept");
    let remaining = store.git_identities().unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].sources, [IdentitySource::GlobalGitConfig]);
    assert!(matches!(
        store.remove_git_identity(&manual, at(2)),
        Err(StoreError::NotFound { .. })
    ));
    assert!(matches!(
        store.set_git_identity_enabled(&manual, true, at(2)),
        Err(StoreError::NotFound { .. })
    ));
}

#[test]
fn retention_settings_default_to_no_bodies_and_persist() {
    let mut store = SqliteStore::open_in_memory().unwrap();
    assert_eq!(
        store.retention_settings().unwrap(),
        RetentionSettings::default()
    );
    let on = RetentionSettings {
        store_own_bodies: true,
        max_age_days: None,
    };
    store.set_retention_settings(on).unwrap();
    assert_eq!(store.retention_settings().unwrap(), on);
}

fn status(path: &str, state: GitRepositoryState, minute: u32) -> GitRepositoryStatus {
    let error = matches!(
        state,
        GitRepositoryState::Unreadable | GitRepositoryState::Failed
    );
    GitRepositoryStatus {
        path: path.to_owned(),
        clone: None,
        state,
        error_code: error.then(|| "not_a_repository".to_owned()),
        error_detail: error.then(|| "detail".to_owned()),
        head: (!error).then(|| HeadState::Detached {
            sha: "a".repeat(40),
        }),
        worktree_count: 1,
        commits_added: 2,
        last_sync_at: at(minute),
        last_ok_at: None,
    }
}

#[test]
fn repository_status_keeps_the_last_success_and_marks_vanished_ones_missing() {
    let mut store = SqliteStore::open_in_memory().unwrap();
    store
        .record_git_repository_status(&status("C:\\a", GitRepositoryState::Ok, 1))
        .unwrap();
    store
        .record_git_repository_status(&status("C:\\b", GitRepositoryState::Ok, 1))
        .unwrap();
    store
        .record_git_repository_status(&status("C:\\a", GitRepositoryState::Failed, 2))
        .unwrap();
    let a = &store.git_repositories().unwrap()[0];
    assert_eq!(a.state, GitRepositoryState::Failed);
    assert_eq!(a.last_ok_at, Some(at(1)), "last success kept");
    assert!(a.head.is_some(), "last known HEAD kept");

    assert_eq!(
        store
            .mark_missing_git_repositories(&["c:/a".to_owned()], at(3))
            .unwrap(),
        1
    );
    let b = &store.git_repositories().unwrap()[1];
    assert_eq!(b.state, GitRepositoryState::Missing);
    assert!(store.remove_git_repository_status("C:\\B").unwrap());

    let mut bad = status("C:\\c", GitRepositoryState::Failed, 4);
    bad.error_code = None;
    assert!(store.record_git_repository_status(&bad).is_err());
    let mut bad = status("C:\\c", GitRepositoryState::Ok, 4);
    bad.error_code = Some("x".to_owned());
    assert!(store.record_git_repository_status(&bad).is_err());
}
