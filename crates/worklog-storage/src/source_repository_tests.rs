//! Repositories chosen for a provider connection and their sync status (migration 0006).

use worklog_credentials::MemoryCredentialStore;
use worklog_evidence::{
    Actor, EvidenceAttributes, EvidenceItem, EvidenceRevision, RepositoryRef,
    ReviewCommentAttributes, RevisionDraft, SyncRunStatus,
};

use crate::evidence_tests::{UPSTREAM, at, count, fixture, key, pull_request, record};
use crate::source_repositories::SourceRepositoryStatus;

fn comment(id: u64, pr: u64) -> EvidenceRevision {
    EvidenceRevision::new(
        EvidenceItem::github_issue_comment(id),
        RevisionDraft {
            occurred_at: at(10, 30),
            repository: Some(RepositoryRef::Remote(key(UPSTREAM))),
            url: None,
            actor: Actor::Me,
            attributes: EvidenceAttributes::ReviewComment(ReviewCommentAttributes {
                change_request: EvidenceItem::github_pull_request(pr).uid().clone(),
                review: None,
                in_reply_to: None,
                discussion: None,
                path: None,
                line: None,
                updated_at: None,
                body: None,
            }),
        },
    )
    .unwrap()
}

fn failed(code: &str) -> SourceRepositoryStatus {
    SourceRepositoryStatus {
        status: SyncRunStatus::Failed,
        last_sync_at: at(12, 0),
        last_ok_at: None,
        error_code: Some(code.to_owned()),
        error_detail: Some("the token cannot see this repository".to_owned()),
        pull_requests_seen: 0,
        items_recorded: 0,
    }
}

#[test]
fn repositories_are_chosen_per_connection_and_host() {
    let mut f = fixture();
    let repo = key(UPSTREAM);
    assert!(
        f.store
            .add_source_repository(f.github, &repo, at(9, 0))
            .unwrap()
    );
    assert!(
        !f.store
            .add_source_repository(f.github, &repo, at(9, 5))
            .unwrap()
    );
    let chosen = f.store.source_repositories(f.github).unwrap();
    assert_eq!(chosen.len(), 1);
    assert_eq!(chosen[0].key, repo);
    assert_eq!(chosen[0].added_at, at(9, 0));
    assert_eq!(chosen[0].status, None);

    // Another host, the local Git source, and an excluded repository are refused.
    let gitlab = key("https://gitlab.example.com/team/app");
    assert!(
        f.store
            .add_source_repository(f.github, &gitlab, at(9, 0))
            .is_err()
    );
    assert!(
        f.store
            .add_source_repository(f.git, &repo, at(9, 0))
            .is_err()
    );
    let excluded = key("https://github.com/upstream/secret");
    f.store
        .exclude_remote_repository(&excluded, at(9, 0))
        .unwrap();
    assert!(
        f.store
            .add_source_repository(f.github, &excluded, at(9, 0))
            .is_err()
    );

    assert!(f.store.remove_source_repository(f.github, &repo).unwrap());
    assert!(!f.store.remove_source_repository(f.github, &repo).unwrap());
    assert!(f.store.source_repositories(f.github).unwrap().is_empty());
}

#[test]
fn status_keeps_the_last_complete_sync_and_validates_codes() {
    let mut f = fixture();
    let repo = key(UPSTREAM);
    f.store
        .add_source_repository(f.github, &repo, at(9, 0))
        .unwrap();
    let ok = SourceRepositoryStatus {
        status: SyncRunStatus::Ok,
        last_sync_at: at(11, 0),
        last_ok_at: None,
        error_code: None,
        error_detail: None,
        pull_requests_seen: 3,
        items_recorded: 7,
    };
    f.store
        .record_source_repository_status(f.github, &repo, &ok)
        .unwrap();
    f.store
        .record_source_repository_status(f.github, &repo, &failed("not_found"))
        .unwrap();
    let status = f.store.source_repositories(f.github).unwrap()[0]
        .status
        .clone()
        .unwrap();
    assert_eq!(status.status, SyncRunStatus::Failed);
    assert_eq!(status.last_sync_at, at(12, 0));
    assert_eq!(
        status.last_ok_at,
        Some(at(11, 0)),
        "the last good sync is kept"
    );
    assert_eq!(status.error_code.as_deref(), Some("not_found"));

    for bad in [
        SourceRepositoryStatus {
            error_code: None,
            ..failed("x")
        },
        SourceRepositoryStatus {
            status: SyncRunStatus::Ok,
            ..failed("x")
        },
        SourceRepositoryStatus {
            status: SyncRunStatus::Running,
            ..failed("x")
        },
        failed("Not Found: {\"message\":\"…\"}"),
    ] {
        assert!(
            f.store
                .record_source_repository_status(f.github, &repo, &bad)
                .is_err()
        );
    }
    // A repository that is not chosen cannot get a status.
    let other = key("https://github.com/upstream/other");
    assert!(
        f.store
            .record_source_repository_status(f.github, &other, &ok)
            .is_err()
    );
}

#[test]
fn choices_go_with_the_connection_and_never_touch_evidence() {
    let mut f = fixture();
    let repo = key(UPSTREAM);
    f.store
        .add_source_repository(f.github, &repo, at(9, 0))
        .unwrap();
    record(&mut f, &pull_request(1001, "Fix"), at(10, 0));
    // Dropping the choice keeps the evidence.
    f.store.remove_source_repository(f.github, &repo).unwrap();
    assert_eq!(count(&f.store, "SELECT count(*) FROM evidence_items"), 1);
    // Removing the connection removes its choices by cascade.
    f.store
        .add_source_repository(f.github, &repo, at(9, 0))
        .unwrap();
    let mut credentials = MemoryCredentialStore::new();
    f.store
        .remove_evidence_source(f.github, &mut credentials)
        .unwrap();
    assert_eq!(
        count(&f.store, "SELECT count(*) FROM source_repositories"),
        0
    );
}

#[test]
fn forgetting_a_repository_drops_its_choice() {
    let mut f = fixture();
    let repo = key(UPSTREAM);
    f.store
        .add_source_repository(f.github, &repo, at(9, 0))
        .unwrap();
    f.store.forget_remote_repository(&repo).unwrap();
    assert!(f.store.source_repositories(f.github).unwrap().is_empty());
}

#[test]
fn items_of_a_pull_request_are_listed_per_source() {
    let mut f = fixture();
    record(&mut f, &pull_request(1001, "Fix"), at(10, 0));
    record(&mut f, &comment(1, 1001), at(10, 0));
    record(&mut f, &comment(2, 1001), at(10, 0));
    record(&mut f, &comment(3, 2002), at(10, 0));
    let pr = EvidenceItem::github_pull_request(1001).uid().clone();
    let items = f
        .store
        .observed_change_request_items(f.github, &pr)
        .unwrap();
    assert_eq!(
        items,
        vec![
            EvidenceItem::github_issue_comment(1).uid().clone(),
            EvidenceItem::github_issue_comment(2).uid().clone(),
        ]
    );
    assert!(f.store.is_observed_by(f.github, &pr).unwrap());
    assert!(!f.store.is_observed_by(f.git, &pr).unwrap());
    assert!(
        f.store
            .observed_change_request_items(f.git, &pr)
            .unwrap()
            .is_empty()
    );
}
