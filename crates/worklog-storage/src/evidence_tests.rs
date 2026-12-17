//! Evidence storage invariants (ADR-0008, ADR-0010, ADR-0011).

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Duration, TimeZone, Utc};
use worklog_core::StoreError;
use worklog_evidence::{
    Actor, ApprovalAttributes, ApprovalSource, AssociationBasis, Authorship,
    ChangeRequestAttributes, ChangeRequestCommit, ChangeRequestState, CloneSighting,
    CommitAttributes, CommitFacts, CommitSha, Email, EmailIdentity, EvidenceAttributes,
    EvidenceItem, EvidenceKind, EvidenceRevision, GitLabApprovalKey, GitLabInstance,
    HostedProvider, HostedRepository, IdentitySet, IdentitySource, LocalClone, LocalCloneId,
    OtherPerson, ProjectAssociation, ProjectResolution, ProviderAccount, RemoteRepository,
    RemoteRepositoryKey, RepositoryRef, RequestedReviewer, ReviewCommentAttributes, RevisionDraft,
    RevisionOutcome, SyncRunId, SyncRunStatus, UpstreamStatus,
};

use crate::evidence::{EvidenceSourceId, NewEvidenceSource, PurgeSummary, RecordOutcome};
use crate::projects::ProjectError;
use crate::store::SqliteStore;

use worklog_credentials::{CredentialName, CredentialProvider, MemoryCredentialStore};

fn cred(provider: CredentialProvider, id: &str) -> CredentialName {
    CredentialName::new(provider, id).unwrap()
}

pub(crate) fn at(hour: u32, minute: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 8, hour, minute, 0)
        .single()
        .unwrap()
}

pub(crate) fn sha(c: char) -> CommitSha {
    CommitSha::parse(&c.to_string().repeat(40)).unwrap()
}

pub(crate) fn key(url: &str) -> RemoteRepositoryKey {
    RemoteRepositoryKey::from_remote_url(url).unwrap()
}

pub(crate) fn colleague() -> Actor {
    Actor::Other(OtherPerson::new(Some("colleague"), Some(99)).unwrap())
}

fn account() -> ProviderAccount {
    ProviderAccount {
        user_id: 42,
        login: "me".to_owned(),
    }
}

pub(crate) fn identities() -> IdentitySet {
    IdentitySet::new(vec![EmailIdentity {
        email: Email::parse("me@example.com").unwrap(),
        source: IdentitySource::GlobalGitConfig,
        enabled: true,
    }])
}

pub(crate) const UPSTREAM: &str = "https://github.com/upstream/app";

pub(crate) fn pull_request(id: u64, title: &str) -> EvidenceRevision {
    EvidenceRevision::new(
        EvidenceItem::github_pull_request(id),
        RevisionDraft {
            occurred_at: at(10, 0),
            repository: Some(RepositoryRef::Remote(key(UPSTREAM))),
            url: None,
            actor: Actor::Me,
            attributes: EvidenceAttributes::ChangeRequest(ChangeRequestAttributes {
                number: 4,
                title: title.to_owned(),
                state: ChangeRequestState::Open,
                draft: false,
                created_at: at(10, 0),
                updated_at: at(11, 0),
                closed_at: None,
                merged_at: None,
                source_repository: None,
                source_branch: "fix".to_owned(),
                target_branch: "main".to_owned(),
                requested_reviewers: vec![RequestedReviewer(colleague())],
                commits: vec![ChangeRequestCommit {
                    sha: sha('a'),
                    authorship: Authorship::SelfAuthored,
                }],
                commits_truncated: false,
                body: None,
            }),
        },
    )
    .unwrap()
}

pub(crate) fn commit(c: char, minute: u32) -> EvidenceRevision {
    let facts = CommitFacts {
        author_email: "me@example.com".to_owned(),
        author_name: "Me".to_owned(),
        committer_email: "me@example.com".to_owned(),
        committer_name: "Me".to_owned(),
        parents: vec![],
        authored_at: at(9, minute),
        committed_at: at(9, minute),
        subject: format!("Commit {c}"),
        body: None,
        files: vec![],
    };
    EvidenceRevision::new(
        EvidenceItem::commit(&sha(c)),
        RevisionDraft {
            occurred_at: at(9, minute),
            repository: None,
            url: None,
            actor: Actor::Me,
            attributes: EvidenceAttributes::Commit(
                CommitAttributes::from_facts(&identities(), facts).unwrap(),
            ),
        },
    )
    .unwrap()
}

pub(crate) fn clone_with(path: &str, remotes: &[(&str, &str)]) -> LocalClone {
    let remotes: BTreeMap<String, RemoteRepositoryKey> = remotes
        .iter()
        .map(|(name, url)| ((*name).to_owned(), key(url)))
        .collect();
    LocalClone::new(path, &format!("{path}\\.git"), BTreeSet::new(), remotes).unwrap()
}

pub(crate) fn sighting(c: char, clone: &LocalClone) -> CloneSighting {
    CloneSighting {
        commit: sha(c),
        clone: clone.id().clone(),
        ref_name: "refs/heads/main".to_owned(),
        seen_at: at(12, 0),
    }
}

pub(crate) struct Fixture {
    pub(crate) store: SqliteStore,
    pub(crate) github: EvidenceSourceId,
    pub(crate) git: EvidenceSourceId,
    pub(crate) github_run: SyncRunId,
    pub(crate) git_run: SyncRunId,
}

pub(crate) fn fixture() -> Fixture {
    let mut store = SqliteStore::open_in_memory().unwrap();
    let github = store
        .add_evidence_source(
            &NewEvidenceSource::github(account(), cred(CredentialProvider::GitHub, "github.com")),
            at(8, 0),
        )
        .unwrap();
    let git = store
        .add_evidence_source(&NewEvidenceSource::local_git(), at(8, 0))
        .unwrap();
    let github_run = store.start_sync_run(github, at(8, 0)).unwrap();
    let git_run = store.start_sync_run(git, at(8, 0)).unwrap();
    Fixture {
        store,
        github,
        git,
        github_run,
        git_run,
    }
}

pub(crate) fn count(store: &SqliteStore, sql: &str) -> i64 {
    store.conn.query_row(sql, [], |row| row.get(0)).unwrap()
}

pub(crate) fn record(
    f: &mut Fixture,
    revision: &EvidenceRevision,
    when: DateTime<Utc>,
) -> RecordOutcome {
    f.store
        .record_evidence(f.github, f.github_run, revision, when)
        .unwrap()
}

// ------------------------------------------------------------------ deduplication

#[test]
fn identical_evidence_adds_no_revision_and_changes_add_one() {
    let mut f = fixture();
    let original = pull_request(1001, "Fix overflow");
    let renamed = pull_request(1001, "Fix overflow in export");

    assert_eq!(
        record(&mut f, &original, at(12, 0)),
        RecordOutcome::Recorded(RevisionOutcome::NewItem)
    );
    for minute in 1..=3 {
        assert_eq!(
            record(&mut f, &original, at(12, minute)),
            RecordOutcome::Recorded(RevisionOutcome::Unchanged)
        );
    }
    assert_eq!(
        count(&f.store, "SELECT count(*) FROM evidence_revisions"),
        1
    );

    assert_eq!(
        record(&mut f, &renamed, at(13, 0)),
        RecordOutcome::Recorded(RevisionOutcome::NewRevision)
    );
    assert_eq!(
        record(&mut f, &original, at(14, 0)),
        RecordOutcome::Recorded(RevisionOutcome::RevertedToKnown)
    );
    assert_eq!(count(&f.store, "SELECT count(*) FROM evidence_items"), 1);
    assert_eq!(
        count(&f.store, "SELECT count(*) FROM evidence_revisions"),
        2
    );

    let uid = original.item().uid();
    let history = f.store.evidence_history(uid).unwrap();
    assert_eq!(history, [original.clone(), renamed]);
    let current = f.store.current_evidence(uid).unwrap().unwrap();
    assert_eq!(
        current.revision, original,
        "reverting makes the old revision current"
    );
    assert_eq!(current.state.last_seen_at, at(14, 0));
    assert_eq!(current.state.last_seen_run, Some(f.github_run));

    let run = f.store.sync_run(f.github_run).unwrap();
    assert_eq!((run.items_seen, run.revisions_added), (6, 2));
}

#[test]
fn sync_metadata_changes_without_touching_revisions() {
    let mut f = fixture();
    let pr = pull_request(1001, "Fix overflow");
    record(&mut f, &pr, at(12, 0));
    let revisions = |store: &SqliteStore| -> Vec<(i64, String, i64)> {
        let mut stmt = store
            .conn
            .prepare("SELECT id, data, recorded_at FROM evidence_revisions ORDER BY id")
            .unwrap();
        stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    let before = revisions(&f.store);

    record(&mut f, &pr, at(15, 0));
    assert_eq!(
        f.store
            .mark_not_seen(&[pr.item().uid().clone()], at(16, 0))
            .unwrap(),
        1
    );
    assert_eq!(revisions(&f.store), before);
    let stored = f.store.current_evidence(pr.item().uid()).unwrap().unwrap();
    assert_eq!(stored.state.last_seen_at, at(15, 0));
    assert_eq!(
        stored.state.upstream,
        UpstreamStatus::NotSeenSince { since: at(16, 0) }
    );

    // Seen again: present, still no new revision.
    record(&mut f, &pr, at(17, 0));
    let stored = f.store.current_evidence(pr.item().uid()).unwrap().unwrap();
    assert_eq!(stored.state.upstream, UpstreamStatus::Present);
    assert_eq!(revisions(&f.store), before);
}

#[test]
fn source_evidence_rows_are_append_only() {
    let mut f = fixture();
    record(&mut f, &pull_request(1001, "Fix overflow"), at(12, 0));
    for sql in [
        "UPDATE evidence_items SET external_id = '1002'",
        "UPDATE evidence_revisions SET data = data",
        "UPDATE evidence_revisions SET occurred_at = 0",
    ] {
        let err = f.store.conn.execute(sql, []).unwrap_err();
        assert!(err.to_string().contains("append-only"), "{sql}: {err}");
    }
}

#[test]
fn stored_revisions_are_revalidated_on_read() {
    let mut f = fixture();
    let pr = pull_request(1001, "Fix overflow");
    record(&mut f, &pr, at(12, 0));
    // Simulate tampering below the API: the stored hash no longer matches the content.
    f.store
        .conn
        .execute_batch(
            "DROP TRIGGER evidence_revisions_append_only;
             UPDATE evidence_revisions SET data = replace(data, 'Fix overflow', 'Tampered');",
        )
        .unwrap();
    assert!(f.store.current_evidence(pr.item().uid()).is_err());
    assert!(f.store.evidence_history(pr.item().uid()).is_err());
}

#[test]
fn evidence_identity_cannot_change() {
    let mut f = fixture();
    f.store
        .conn
        .execute(
            "INSERT INTO evidence_items (uid, kind, provider, external_id, first_recorded_at)
             VALUES ('github:pull_request:1001', 'review', 'github', '1001', 0)",
            [],
        )
        .unwrap();
    let err = f
        .store
        .record_evidence(f.github, f.github_run, &pull_request(1001, "x"), at(12, 0))
        .unwrap_err();
    assert!(matches!(err, StoreError::InvalidData(ref m) if m.contains("cannot change")));
    assert_eq!(
        count(&f.store, "SELECT count(*) FROM evidence_revisions"),
        0
    );
}

#[test]
fn runs_must_belong_to_the_source_and_be_running() {
    let mut f = fixture();
    let pr = pull_request(1001, "x");
    assert!(
        f.store
            .record_evidence(f.github, f.git_run, &pr, at(12, 0))
            .is_err()
    );
    f.store
        .finish_sync_run(f.github_run, SyncRunStatus::Ok, at(12, 0), None)
        .unwrap();
    assert!(
        f.store
            .record_evidence(f.github, f.github_run, &pr, at(12, 1))
            .is_err()
    );
    assert!(
        f.store
            .finish_sync_run(f.github_run, SyncRunStatus::Ok, at(12, 2), None)
            .is_err(),
        "a run finishes once"
    );
    // Commits and provider items each have their own entry point.
    assert!(
        f.store
            .record_evidence(f.git, f.git_run, &commit('a', 0), at(12, 0))
            .is_err()
    );
}

#[test]
fn sync_runs_store_only_short_error_codes() {
    let mut f = fixture();
    for bad in [
        "",
        "HTTP 401",
        "token=ghp_secret",
        &"x".repeat(65),
        "Unauthorized",
    ] {
        assert!(
            f.store
                .finish_sync_run(f.github_run, SyncRunStatus::Failed, at(12, 0), Some(bad))
                .is_err(),
            "{bad:?}"
        );
    }
    assert!(
        f.store
            .finish_sync_run(f.github_run, SyncRunStatus::Running, at(12, 0), None)
            .is_err()
    );
    assert!(
        f.store
            .finish_sync_run(f.github_run, SyncRunStatus::Ok, at(12, 0), Some("http_500"))
            .is_err(),
        "an ok run has no error"
    );
    f.store
        .finish_sync_run(
            f.github_run,
            SyncRunStatus::Failed,
            at(12, 0),
            Some("http_401"),
        )
        .unwrap();
    let run = f.store.sync_run(f.github_run).unwrap();
    assert_eq!(run.status, SyncRunStatus::Failed);
    assert_eq!(run.error_code.as_deref(), Some("http_401"));
    assert_eq!(run.ended_at, Some(at(12, 0)));
}

#[test]
fn sync_cursors_are_kept_per_source_and_scope() {
    let mut f = fixture();
    assert_eq!(f.store.sync_cursor(f.github, "pulls").unwrap(), None);
    f.store
        .set_sync_cursor(f.github, "pulls", "2026-12-08T10:00:00Z", at(10, 0))
        .unwrap();
    f.store
        .set_sync_cursor(f.github, "pulls", "2026-12-08T11:00:00Z", at(11, 0))
        .unwrap();
    f.store
        .set_sync_cursor(f.git, "pulls", "other", at(11, 0))
        .unwrap();
    assert_eq!(
        f.store.sync_cursor(f.github, "pulls").unwrap().as_deref(),
        Some("2026-12-08T11:00:00Z")
    );
    assert_eq!(
        f.store.sync_cursor(f.git, "pulls").unwrap().as_deref(),
        Some("other")
    );
}

#[test]
fn gitlab_review_activity_is_stored_without_any_review_request() {
    let mut store = SqliteStore::open_in_memory().unwrap();
    let gitlab = GitLabInstance::from_base_url("https://scm.example.com").unwrap();
    let source = store
        .add_evidence_source(
            &NewEvidenceSource::gitlab(
                &gitlab,
                account(),
                cred(CredentialProvider::GitLab, "scm.example.com"),
            ),
            at(8, 0),
        )
        .unwrap();
    let run = store.start_sync_run(source, at(8, 0)).unwrap();
    let mr_uid = EvidenceItem::gitlab_merge_request(&gitlab, 11)
        .uid()
        .clone();
    let draft = |minute, attributes| RevisionDraft {
        occurred_at: at(11, minute),
        repository: Some(RepositoryRef::Remote(key(
            "https://scm.example.com/team/app",
        ))),
        url: None,
        actor: Actor::Me,
        attributes,
    };
    let revisions = [
        EvidenceRevision::new(
            EvidenceItem::gitlab_note(&gitlab, 501),
            draft(
                0,
                EvidenceAttributes::ReviewComment(ReviewCommentAttributes {
                    change_request: mr_uid.clone(),
                    review: None,
                    in_reply_to: None,
                    discussion: Some("6a9c1750b37d513a43987b574953fceb50b03ce7".to_owned()),
                    path: None,
                    line: None,
                    updated_at: None,
                    body: None,
                }),
            ),
        )
        .unwrap(),
        EvidenceRevision::new(
            EvidenceItem::gitlab_approval(&gitlab, 11, 42, GitLabApprovalKey::Note(502)),
            draft(
                5,
                EvidenceAttributes::Approval(ApprovalAttributes {
                    change_request: mr_uid.clone(),
                    source: ApprovalSource::SystemNote { note_id: 502 },
                }),
            ),
        )
        .unwrap(),
        EvidenceRevision::new(
            EvidenceItem::gitlab_unapproval(&gitlab, 11, 42, 503),
            draft(
                10,
                EvidenceAttributes::Approval(ApprovalAttributes {
                    change_request: mr_uid.clone(),
                    source: ApprovalSource::SystemNote { note_id: 503 },
                }),
            ),
        )
        .unwrap(),
    ];
    for revision in &revisions {
        assert_eq!(
            store
                .record_evidence(source, run, revision, at(12, 0))
                .unwrap(),
            RecordOutcome::Recorded(RevisionOutcome::NewItem)
        );
    }
    let stored = store
        .current_evidence_between(at(0, 0), at(23, 59))
        .unwrap();
    let kinds: Vec<EvidenceKind> = stored.iter().map(|s| s.revision.item().kind()).collect();
    assert_eq!(
        kinds,
        [
            EvidenceKind::ReviewComment,
            EvidenceKind::Approval,
            EvidenceKind::Unapproval
        ]
    );
    assert!(kinds.iter().all(|k| k.is_review_activity()));
    assert_eq!(
        count(
            &store,
            "SELECT count(*) FROM evidence_items WHERE kind = 'review_request'"
        ),
        0
    );
    // The merge request link is indexed for every review activity.
    assert_eq!(
        store
            .conn
            .query_row(
                "SELECT count(*) FROM evidence_revisions WHERE change_request_uid = ?1",
                [mr_uid.as_str()],
                |row| row.get::<_, i64>(0),
            )
            .unwrap(),
        3
    );
}

// ------------------------------------------------------------ repositories

#[test]
fn instances_on_one_host_with_different_ports_are_distinct_repositories() {
    let mut store = SqliteStore::open_in_memory().unwrap();
    let urls = [
        "https://git.example.com/team/app",
        "https://git.example.com:8443/team/app",
        "https://git.example.com:9443/team/app",
    ];
    let ids: BTreeSet<_> = urls
        .iter()
        .map(|url| {
            store
                .upsert_remote_repository(&RemoteRepository::new(key(url)), at(8, 0))
                .unwrap()
        })
        .collect();
    assert_eq!(ids.len(), 3);
    // Default ports and SSH spellings of the same remote reuse the row.
    for alias in [
        "https://git.example.com:443/team/app.git",
        "https://user:secret@git.example.com/Team/App",
    ] {
        let id = store
            .upsert_remote_repository(&RemoteRepository::new(key(alias)), at(8, 0))
            .unwrap();
        assert!(ids.contains(&id), "{alias}");
    }
    assert_eq!(count(&store, "SELECT count(*) FROM remote_repositories"), 3);
    let stored = store
        .remote_repository(&key("https://git.example.com:8443/team/app"))
        .unwrap()
        .unwrap();
    assert_eq!(stored.repository.key().port(), Some(8443));
    assert_eq!(
        store
            .remote_repository(&key("https://git.example.com/team/app"))
            .unwrap()
            .unwrap()
            .repository
            .key()
            .port(),
        None
    );
    // Nothing that looks like a credential is stored.
    assert_eq!(
        count(
            &store,
            "SELECT count(*) FROM remote_repositories WHERE host LIKE '%secret%' OR path LIKE '%secret%' OR host LIKE '%@%'"
        ),
        0
    );
}

#[test]
fn provider_facts_and_forks_round_trip() {
    let mut store = SqliteStore::open_in_memory().unwrap();
    let fork = RemoteRepository::hosted(
        key("https://github.com/me/app"),
        HostedRepository {
            provider: HostedProvider::GitHub,
            instance: "github.com".to_owned(),
            provider_id: 7,
            fork_parent: Some(key(UPSTREAM)),
        },
    )
    .unwrap();
    store.upsert_remote_repository(&fork, at(8, 0)).unwrap();
    let stored = store.remote_repository(fork.key()).unwrap().unwrap();
    assert_eq!(stored.repository, fork);
    assert!(!stored.excluded);
    // Learning only the URL later keeps the provider facts.
    store
        .upsert_remote_repository(&RemoteRepository::new(fork.key().clone()), at(9, 0))
        .unwrap();
    assert_eq!(
        store
            .remote_repository(fork.key())
            .unwrap()
            .unwrap()
            .repository,
        fork
    );
    assert!(store.remote_repository(&key(UPSTREAM)).unwrap().is_some());
}

// ------------------------------------------------------------ commits and clones

#[test]
fn commits_are_recorded_with_their_sightings() {
    let mut f = fixture();
    let clone = clone_with("C:\\src\\app", &[("origin", UPSTREAM)]);
    f.store.upsert_local_clone(&clone, at(8, 0)).unwrap();
    let a = commit('a', 0);
    assert_eq!(
        f.store
            .record_commit(f.git, f.git_run, &a, &sighting('a', &clone))
            .unwrap(),
        RecordOutcome::Recorded(RevisionOutcome::NewItem)
    );
    assert_eq!(
        f.store
            .record_commit(f.git, f.git_run, &a, &sighting('a', &clone))
            .unwrap(),
        RecordOutcome::Recorded(RevisionOutcome::Unchanged)
    );
    let sightings = f.store.clone_sightings(&sha('a')).unwrap();
    assert_eq!(sightings, [sighting('a', &clone)]);
    let stored = f.store.local_clone(clone.id()).unwrap().unwrap();
    assert_eq!(stored.clone, clone);
    // A sighting of another commit is refused.
    assert!(
        f.store
            .record_commit(f.git, f.git_run, &a, &sighting('b', &clone))
            .is_err()
    );
}

#[test]
fn excluding_a_clone_removes_only_commits_not_seen_elsewhere() {
    let mut f = fixture();
    let first = clone_with("C:\\src\\app", &[]);
    let second = clone_with("D:\\work\\app", &[]);
    f.store.upsert_local_clone(&first, at(8, 0)).unwrap();
    f.store.upsert_local_clone(&second, at(8, 0)).unwrap();
    let (a, b) = (commit('a', 0), commit('b', 1));
    f.store
        .record_commit(f.git, f.git_run, &a, &sighting('a', &first))
        .unwrap();
    f.store
        .record_commit(f.git, f.git_run, &a, &sighting('a', &second))
        .unwrap();
    f.store
        .record_commit(f.git, f.git_run, &b, &sighting('b', &first))
        .unwrap();

    let summary = f.store.exclude_local_clone(first.id()).unwrap();
    assert_eq!(
        summary,
        PurgeSummary {
            items_deleted: 1,
            clones_affected: 1
        }
    );
    assert!(f.store.current_evidence(b.item().uid()).unwrap().is_none());
    assert!(
        f.store.current_evidence(a.item().uid()).unwrap().is_some(),
        "still in second"
    );
    assert_eq!(f.store.clone_sightings(&sha('a')).unwrap().len(), 1);
    assert!(f.store.local_clone(first.id()).unwrap().unwrap().excluded);
    // An excluded clone is never collected again.
    assert_eq!(
        f.store
            .record_commit(f.git, f.git_run, &b, &sighting('b', &first))
            .unwrap(),
        RecordOutcome::SkippedExcluded
    );
    // Upserting it again does not lift the exclusion.
    f.store.upsert_local_clone(&first, at(9, 0)).unwrap();
    assert!(f.store.local_clone(first.id()).unwrap().unwrap().excluded);

    // Forgetting the second clone removes the last sighting, then the commit.
    let summary = f.store.forget_local_clone(second.id()).unwrap();
    assert_eq!(summary.items_deleted, 1);
    assert!(f.store.local_clone(second.id()).unwrap().is_none());
    assert_eq!(count(&f.store, "SELECT count(*) FROM evidence_items"), 0);
    assert_eq!(
        count(&f.store, "SELECT count(*) FROM evidence_revisions"),
        0
    );
    assert_eq!(count(&f.store, "SELECT count(*) FROM evidence_state"), 0);
}

#[test]
fn excluding_a_remote_repository_purges_its_evidence_and_clones() {
    let mut f = fixture();
    let clone = clone_with("C:\\src\\app", &[("upstream", UPSTREAM)]);
    let other = clone_with(
        "C:\\src\\other",
        &[("origin", "https://github.com/me/other")],
    );
    f.store.upsert_local_clone(&clone, at(8, 0)).unwrap();
    f.store.upsert_local_clone(&other, at(8, 0)).unwrap();
    let pr = pull_request(1001, "Fix overflow");
    record(&mut f, &pr, at(12, 0));
    f.store
        .record_commit(f.git, f.git_run, &commit('a', 0), &sighting('a', &clone))
        .unwrap();
    f.store
        .record_commit(f.git, f.git_run, &commit('b', 1), &sighting('b', &other))
        .unwrap();
    let project = f.store.create_project("App", at(8, 0)).unwrap();
    f.store
        .set_project_override(pr.item().uid(), project, at(12, 0))
        .unwrap();

    let summary = f
        .store
        .exclude_remote_repository(&key(UPSTREAM), at(13, 0))
        .unwrap();
    assert_eq!(
        summary,
        PurgeSummary {
            items_deleted: 2,
            clones_affected: 1
        }
    );
    assert!(f.store.current_evidence(pr.item().uid()).unwrap().is_none());
    assert!(
        f.store
            .current_evidence(commit('a', 0).item().uid())
            .unwrap()
            .is_none()
    );
    assert!(
        f.store
            .current_evidence(commit('b', 1).item().uid())
            .unwrap()
            .is_some()
    );
    assert!(f.store.local_clone(clone.id()).unwrap().unwrap().excluded);
    assert!(!f.store.local_clone(other.id()).unwrap().unwrap().excluded);
    assert_eq!(
        count(&f.store, "SELECT count(*) FROM evidence_project_overrides"),
        0
    );
    assert!(
        f.store
            .remote_repository(&key(UPSTREAM))
            .unwrap()
            .unwrap()
            .excluded
    );

    // Never collected again, from any source or clone.
    assert_eq!(
        record(&mut f, &pr, at(14, 0)),
        RecordOutcome::SkippedExcluded
    );
    let new_clone = clone_with("E:\\fresh\\app", &[("origin", UPSTREAM)]);
    f.store.upsert_local_clone(&new_clone, at(14, 0)).unwrap();
    assert!(
        f.store
            .local_clone(new_clone.id())
            .unwrap()
            .unwrap()
            .excluded
    );
}

#[test]
fn excluding_an_unknown_repository_blocks_it_in_advance() {
    let mut f = fixture();
    let summary = f
        .store
        .exclude_remote_repository(&key(UPSTREAM), at(8, 0))
        .unwrap();
    assert_eq!(summary, PurgeSummary::default());
    assert_eq!(
        record(&mut f, &pull_request(1001, "x"), at(12, 0)),
        RecordOutcome::SkippedExcluded
    );
    assert_eq!(count(&f.store, "SELECT count(*) FROM evidence_items"), 0);
}

#[test]
fn forgetting_a_remote_repository_deletes_it_so_it_can_be_rediscovered() {
    let mut f = fixture();
    let clone = clone_with("C:\\src\\app", &[("origin", UPSTREAM)]);
    f.store.upsert_local_clone(&clone, at(8, 0)).unwrap();
    record(&mut f, &pull_request(1001, "x"), at(12, 0));
    let project = f.store.create_project("App", at(8, 0)).unwrap();
    f.store
        .link_project_repository(project, &RepositoryRef::Remote(key(UPSTREAM)), at(8, 0))
        .unwrap();

    let summary = f.store.forget_remote_repository(&key(UPSTREAM)).unwrap();
    assert_eq!(
        summary,
        PurgeSummary {
            items_deleted: 1,
            clones_affected: 1
        }
    );
    assert!(f.store.remote_repository(&key(UPSTREAM)).unwrap().is_none());
    assert!(f.store.local_clone(clone.id()).unwrap().is_none());
    assert_eq!(
        count(&f.store, "SELECT count(*) FROM project_repositories"),
        0
    );
    assert!(matches!(
        f.store.forget_remote_repository(&key(UPSTREAM)),
        Err(StoreError::NotFound { .. })
    ));
    // Not excluded: it is collected again when seen again.
    assert_eq!(
        record(&mut f, &pull_request(1001, "x"), at(13, 0)),
        RecordOutcome::Recorded(RevisionOutcome::NewItem)
    );
}

// ------------------------------------------------------------ provenance (ADR-0011)

fn second_github(f: &mut Fixture) -> (EvidenceSourceId, SyncRunId) {
    let source = f
        .store
        .add_evidence_source(
            &NewEvidenceSource::github(
                ProviderAccount {
                    user_id: 43,
                    login: "me-work".to_owned(),
                },
                cred(CredentialProvider::GitHub, "github.com-2"),
            ),
            at(8, 0),
        )
        .unwrap();
    let run = f.store.start_sync_run(source, at(8, 0)).unwrap();
    (source, run)
}

/// Local Git sees commit `a` in a clone of UPSTREAM; GitHub sees it in UPSTREAM.
fn commit_seen_by_both(f: &mut Fixture) -> (LocalClone, EvidenceRevision) {
    let clone = clone_with("C:\\src\\app", &[("origin", UPSTREAM)]);
    f.store.upsert_local_clone(&clone, at(8, 0)).unwrap();
    let a = commit('a', 0);
    assert_eq!(
        f.store
            .record_commit(f.git, f.git_run, &a, &sighting('a', &clone))
            .unwrap(),
        RecordOutcome::Recorded(RevisionOutcome::NewItem)
    );
    assert_eq!(
        f.store
            .record_hosted_commit(f.github, f.github_run, &a, &key(UPSTREAM), at(12, 30))
            .unwrap(),
        RecordOutcome::Recorded(RevisionOutcome::Unchanged),
        "the same content from another source is the same revision"
    );
    (clone, a)
}

fn observers(f: &Fixture, revision: &EvidenceRevision) -> Vec<EvidenceSourceId> {
    f.store
        .evidence_observations(revision.item().uid())
        .unwrap()
        .into_iter()
        .map(|o| o.source)
        .collect()
}

fn totals(f: &Fixture) -> [i64; 6] {
    [
        "evidence_items",
        "evidence_revisions",
        "evidence_state",
        "evidence_observations",
        "revision_observations",
        "clone_sightings",
    ]
    .map(|table| count(&f.store, &format!("SELECT count(*) FROM {table}")))
}

#[test]
fn local_git_and_github_observe_the_same_commit() {
    let mut f = fixture();
    let (_, a) = commit_seen_by_both(&mut f);
    assert_eq!(totals(&f), [1, 1, 1, 2, 2, 1]);
    let observations = f.store.evidence_observations(a.item().uid()).unwrap();
    assert_eq!(observations.len(), 2);
    assert_eq!(
        (observations[0].source, observations[0].repository.clone()),
        (f.github, Some(key(UPSTREAM)))
    );
    assert_eq!(
        (observations[1].source, observations[1].repository.clone()),
        (f.git, None)
    );
    assert!(observations.iter().all(|o| &o.revision == a.content_hash()));
    assert_eq!(
        f.store.revision_provenance(a.item().uid()).unwrap(),
        [(a.content_hash().clone(), vec![f.github, f.git])]
    );
}

#[test]
fn removing_local_git_keeps_a_commit_github_still_observes() {
    let mut f = fixture();
    let (_, a) = commit_seen_by_both(&mut f);
    let project = f.store.create_project("App", at(8, 0)).unwrap();
    f.store
        .link_project_repository(project, &RepositoryRef::Remote(key(UPSTREAM)), at(8, 0))
        .unwrap();

    let summary = f
        .store
        .remove_evidence_source(f.git, &mut MemoryCredentialStore::new())
        .unwrap();
    assert_eq!(summary.items_deleted, 0);
    assert_eq!(
        totals(&f),
        [1, 1, 1, 1, 1, 0],
        "only local Git's observations went"
    );
    assert_eq!(observers(&f, &a), [f.github]);
    assert_eq!(
        f.store.evidence_history(a.item().uid()).unwrap(),
        std::slice::from_ref(&a)
    );
    let stored = f.store.current_evidence(a.item().uid()).unwrap().unwrap();
    assert_eq!(stored.revision, a);
    assert_eq!(stored.state.last_seen_at, at(12, 30));
    assert_eq!(stored.state.last_seen_run, Some(f.github_run));
    // Still resolved to its project through the repository GitHub saw it in.
    assert!(matches!(
        f.store.resolve_project(a.item().uid()).unwrap(),
        Some(ProjectResolution::Resolved(ProjectAssociation { project: p, .. })) if p == project
    ));
}

#[test]
fn removing_github_keeps_a_commit_local_git_still_observes() {
    let mut f = fixture();
    let (clone, a) = commit_seen_by_both(&mut f);
    let summary = f
        .store
        .remove_evidence_source(f.github, &mut MemoryCredentialStore::new())
        .unwrap();
    assert_eq!(summary.items_deleted, 0);
    assert_eq!(totals(&f), [1, 1, 1, 1, 1, 1]);
    assert_eq!(observers(&f, &a), [f.git]);
    assert_eq!(
        f.store.clone_sightings(&sha('a')).unwrap(),
        [sighting('a', &clone)]
    );
    let stored = f.store.current_evidence(a.item().uid()).unwrap().unwrap();
    assert_eq!(stored.revision, a);
    assert_eq!(
        stored.state.last_seen_at,
        at(12, 0),
        "local Git's last sighting"
    );
}

#[test]
fn removing_the_final_observing_source_deletes_the_evidence() {
    let mut f = fixture();
    let (_, a) = commit_seen_by_both(&mut f);
    let project = f.store.create_project("App", at(8, 0)).unwrap();
    f.store
        .set_project_override(a.item().uid(), project, at(9, 0))
        .unwrap();
    assert_eq!(
        f.store
            .remove_evidence_source(f.git, &mut MemoryCredentialStore::new())
            .unwrap()
            .items_deleted,
        0
    );
    assert_eq!(
        f.store
            .remove_evidence_source(f.github, &mut MemoryCredentialStore::new())
            .unwrap()
            .items_deleted,
        1
    );
    assert_eq!(totals(&f), [0; 6]);
    assert_eq!(
        count(&f.store, "SELECT count(*) FROM evidence_project_overrides"),
        0
    );
    assert!(f.store.current_evidence(a.item().uid()).unwrap().is_none());
}

#[test]
fn two_sources_observing_different_revisions_keep_both_until_removed() {
    for remove_second in [true, false] {
        let mut f = fixture();
        let (second, second_run) = second_github(&mut f);
        let v1 = pull_request(1002, "Shared");
        let v2 = pull_request(1002, "Shared, renamed");
        record(&mut f, &v1, at(12, 0));
        assert_eq!(
            f.store
                .record_evidence(second, second_run, &v2, at(13, 0))
                .unwrap(),
            RecordOutcome::Recorded(RevisionOutcome::NewRevision)
        );
        let uid = v1.item().uid();
        assert_eq!(
            f.store.evidence_history(uid).unwrap(),
            [v1.clone(), v2.clone()]
        );
        let observations = f.store.evidence_observations(uid).unwrap();
        assert_eq!(
            observations
                .iter()
                .map(|o| (o.source, o.revision.clone()))
                .collect::<Vec<_>>(),
            [
                (f.github, v1.content_hash().clone()),
                (second, v2.content_hash().clone())
            ]
        );

        let (removed, kept, kept_source) = if remove_second {
            (second, v1.clone(), f.github)
        } else {
            (f.github, v2.clone(), second)
        };
        let summary = f
            .store
            .remove_evidence_source(removed, &mut MemoryCredentialStore::new())
            .unwrap();
        assert_eq!(summary.items_deleted, 0);
        assert_eq!(
            f.store.evidence_history(uid).unwrap(),
            std::slice::from_ref(&kept)
        );
        assert_eq!(
            f.store.current_evidence(uid).unwrap().unwrap().revision,
            kept
        );
        assert_eq!(
            f.store.revision_provenance(uid).unwrap(),
            [(kept.content_hash().clone(), vec![kept_source])]
        );
    }
}

#[test]
fn a_revision_stays_while_any_source_that_observed_it_remains() {
    let mut f = fixture();
    let (second, second_run) = second_github(&mut f);
    let v1 = pull_request(1002, "Shared");
    let v2 = pull_request(1002, "Shared, renamed");
    // The first source saw both versions; the second only the renamed one.
    record(&mut f, &v1, at(12, 0));
    record(&mut f, &v2, at(13, 0));
    assert_eq!(
        f.store
            .record_evidence(second, second_run, &v2, at(14, 0))
            .unwrap(),
        RecordOutcome::Recorded(RevisionOutcome::Unchanged)
    );
    let uid = v1.item().uid();
    f.store
        .remove_evidence_source(second, &mut MemoryCredentialStore::new())
        .unwrap();
    assert_eq!(
        f.store.evidence_history(uid).unwrap(),
        [v1.clone(), v2.clone()]
    );
    let current = f.store.current_evidence(uid).unwrap().unwrap();
    assert_eq!(
        current.revision, v2,
        "the first source's own latest observation"
    );
    assert_eq!(current.state.last_seen_at, at(13, 0));
    assert_eq!(
        f.store.revision_provenance(uid).unwrap(),
        [
            (v1.content_hash().clone(), vec![f.github]),
            (v2.content_hash().clone(), vec![f.github])
        ]
    );
}

#[test]
fn resyncing_identical_content_after_a_source_is_removed_adds_no_duplicates() {
    let mut f = fixture();
    let (clone, a) = commit_seen_by_both(&mut f);
    f.store
        .remove_evidence_source(f.git, &mut MemoryCredentialStore::new())
        .unwrap();

    // Local Git is connected again and sees the same commit.
    let git = f
        .store
        .add_evidence_source(&NewEvidenceSource::local_git(), at(15, 0))
        .unwrap();
    let run = f.store.start_sync_run(git, at(15, 0)).unwrap();
    let mut later = sighting('a', &clone);
    later.seen_at = at(15, 0);
    assert_eq!(
        f.store.record_commit(git, run, &a, &later).unwrap(),
        RecordOutcome::Recorded(RevisionOutcome::Unchanged)
    );
    // GitHub syncs it again too.
    assert_eq!(
        f.store
            .record_hosted_commit(f.github, f.github_run, &a, &key(UPSTREAM), at(15, 5))
            .unwrap(),
        RecordOutcome::Recorded(RevisionOutcome::Unchanged)
    );
    assert_eq!(totals(&f), [1, 1, 1, 2, 2, 1]);
    assert_eq!(f.store.sync_run(run).unwrap().revisions_added, 0);
    assert_eq!(observers(&f, &a), [f.github, git]);

    // The same for a provider item: one source removed, another reconnected.
    let (second, second_run) = second_github(&mut f);
    let pr = pull_request(1001, "Fix overflow");
    record(&mut f, &pr, at(12, 0));
    f.store
        .record_evidence(second, second_run, &pr, at(12, 1))
        .unwrap();
    f.store
        .remove_evidence_source(second, &mut MemoryCredentialStore::new())
        .unwrap();
    let (again, again_run) = second_github(&mut f);
    assert_eq!(
        f.store
            .record_evidence(again, again_run, &pr, at(16, 0))
            .unwrap(),
        RecordOutcome::Recorded(RevisionOutcome::Unchanged)
    );
    assert_eq!(
        f.store.evidence_history(pr.item().uid()).unwrap(),
        std::slice::from_ref(&pr)
    );
    assert_eq!(observers(&f, &pr), [f.github, again]);
}

#[test]
fn sources_may_only_record_what_they_can_observe() {
    let mut f = fixture();
    let gitlab = GitLabInstance::from_base_url("https://scm.example.com").unwrap();
    let gitlab_source = f
        .store
        .add_evidence_source(
            &NewEvidenceSource::gitlab(
                &gitlab,
                account(),
                cred(CredentialProvider::GitLab, "scm.example.com"),
            ),
            at(8, 0),
        )
        .unwrap();
    let gitlab_run = f.store.start_sync_run(gitlab_source, at(8, 0)).unwrap();
    let clone = clone_with("C:\\src\\app", &[]);
    f.store.upsert_local_clone(&clone, at(8, 0)).unwrap();
    let a = commit('a', 0);

    // A GitHub pull request is not GitLab's to report.
    assert!(
        f.store
            .record_evidence(
                gitlab_source,
                gitlab_run,
                &pull_request(1001, "x"),
                at(12, 0)
            )
            .is_err()
    );
    // Clone sightings come only from local Git; hosted commits only from providers.
    assert!(
        f.store
            .record_commit(f.github, f.github_run, &a, &sighting('a', &clone))
            .is_err()
    );
    assert!(
        f.store
            .record_hosted_commit(f.git, f.git_run, &a, &key(UPSTREAM), at(12, 0))
            .is_err()
    );
    assert!(
        f.store
            .record_hosted_commit(
                f.github,
                f.github_run,
                &pull_request(1001, "x"),
                &key(UPSTREAM),
                at(12, 0)
            )
            .is_err()
    );
    // One local Git source per machine.
    assert!(
        f.store
            .add_evidence_source(&NewEvidenceSource::local_git(), at(8, 0))
            .is_err()
    );
    assert_eq!(totals(&f), [0; 6]);
}

#[test]
fn excluding_a_clone_keeps_commits_a_provider_still_observes() {
    let mut f = fixture();
    let (clone, a) = commit_seen_by_both(&mut f);
    // Exclude the clone only (its remote stays collectable).
    let summary = f.store.exclude_local_clone(clone.id()).unwrap();
    assert_eq!(summary.items_deleted, 0);
    assert_eq!(observers(&f, &a), [f.github]);
    assert!(f.store.clone_sightings(&sha('a')).unwrap().is_empty());
}

#[test]
fn excluding_a_repository_removes_commits_any_source_observed_in_it() {
    let mut f = fixture();
    let a = commit('a', 0);
    f.store
        .record_hosted_commit(f.github, f.github_run, &a, &key(UPSTREAM), at(12, 0))
        .unwrap();
    let summary = f
        .store
        .exclude_remote_repository(&key(UPSTREAM), at(13, 0))
        .unwrap();
    assert_eq!(summary.items_deleted, 1);
    assert_eq!(totals(&f), [0; 6]);
    assert_eq!(
        f.store
            .record_hosted_commit(f.github, f.github_run, &a, &key(UPSTREAM), at(14, 0))
            .unwrap(),
        RecordOutcome::SkippedExcluded
    );
}

#[test]
fn sources_hold_credential_names_never_secrets() {
    let mut store = SqliteStore::open_in_memory().unwrap();
    let id = store
        .add_evidence_source(
            &NewEvidenceSource::github(account(), cred(CredentialProvider::GitHub, "github.com")),
            at(8, 0),
        )
        .unwrap();
    let sources = store.evidence_sources().unwrap();
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].id, id);
    assert_eq!(
        sources[0].credential_name,
        Some(cred(CredentialProvider::GitHub, "github.com"))
    );
    assert_eq!(sources[0].account, Some(account()));
    // The same credential cannot back two connections.
    assert!(
        store
            .add_evidence_source(
                &NewEvidenceSource::github(
                    account(),
                    cred(CredentialProvider::GitHub, "github.com")
                ),
                at(8, 0)
            )
            .is_err()
    );
    // A GitHub connection cannot use a GitLab credential name. (Names outside the app's
    // own namespace cannot even be expressed: see `CredentialName`.)
    assert!(
        store
            .add_evidence_source(
                &NewEvidenceSource::github(
                    account(),
                    cred(CredentialProvider::GitLab, "github.com")
                ),
                at(8, 0)
            )
            .is_err()
    );
}

// ------------------------------------------------------------------ projects

#[test]
fn manual_assignment_overrides_repository_links_and_ambiguity_stays_unresolved() {
    let mut f = fixture();
    let pr = pull_request(1001, "Fix overflow");
    record(&mut f, &pr, at(12, 0));
    let uid = pr.item().uid();
    assert_eq!(
        f.store.resolve_project(uid).unwrap(),
        Some(ProjectResolution::Unresolved)
    );

    let app = f.store.create_project("App", at(8, 0)).unwrap();
    let client = f.store.create_project("Client", at(8, 0)).unwrap();
    assert!(
        f.store.create_project("app", at(8, 0)).is_err(),
        "names ignore case"
    );
    let repo = RepositoryRef::Remote(key(UPSTREAM));
    f.store
        .link_project_repository(app, &repo, at(8, 0))
        .unwrap();
    assert_eq!(
        f.store.resolve_project(uid).unwrap(),
        Some(ProjectResolution::Resolved(ProjectAssociation {
            evidence: uid.clone(),
            project: app,
            basis: AssociationBasis::Repository(repo.clone()),
        }))
    );

    // A repository belongs to one project (ADR-0014): a second project is refused.
    assert!(matches!(
        f.store.link_project_repository(client, &repo, at(8, 0)),
        Err(ProjectError::RepositoryAssigned { project }) if project == "App"
    ));

    f.store.set_project_override(uid, client, at(9, 0)).unwrap();
    let manual = Some(ProjectResolution::Resolved(ProjectAssociation {
        evidence: uid.clone(),
        project: client,
        basis: AssociationBasis::ManualOverride,
    }));
    assert_eq!(f.store.resolve_project(uid).unwrap(), manual);
    // Interpretation never touches source evidence.
    assert_eq!(
        count(&f.store, "SELECT count(*) FROM evidence_revisions"),
        1
    );

    f.store.clear_project_override(uid).unwrap();
    // Unlinking from a project it is not in changes nothing.
    f.store.unlink_project_repository(client, &repo).unwrap();
    assert!(matches!(
        f.store.resolve_project(uid).unwrap(),
        Some(ProjectResolution::Resolved(ProjectAssociation { project, .. })) if project == app
    ));

    // Deleting a project removes its links and overrides, not evidence.
    f.store.set_project_override(uid, app, at(9, 0)).unwrap();
    f.store.delete_project(app).unwrap();
    assert_eq!(
        f.store.resolve_project(uid).unwrap(),
        Some(ProjectResolution::Unresolved)
    );
    assert!(f.store.current_evidence(uid).unwrap().is_some());
    assert!(matches!(
        f.store
            .set_project_override(&pull_request(9, "x").item().uid().clone(), client, at(9, 0)),
        Err(StoreError::NotFound { .. })
    ));
}

#[test]
fn commits_resolve_through_the_clones_they_were_seen_in() {
    let mut f = fixture();
    let clone = clone_with("C:\\src\\app", &[("origin", UPSTREAM)]);
    let local_only = clone_with("C:\\src\\scratch", &[]);
    f.store.upsert_local_clone(&clone, at(8, 0)).unwrap();
    f.store.upsert_local_clone(&local_only, at(8, 0)).unwrap();
    let (a, b) = (commit('a', 0), commit('b', 1));
    f.store
        .record_commit(f.git, f.git_run, &a, &sighting('a', &clone))
        .unwrap();
    f.store
        .record_commit(f.git, f.git_run, &b, &sighting('b', &local_only))
        .unwrap();

    let app = f.store.create_project("App", at(8, 0)).unwrap();
    let scratch = f.store.create_project("Scratch", at(8, 0)).unwrap();
    f.store
        .link_project_repository(app, &RepositoryRef::Remote(key(UPSTREAM)), at(8, 0))
        .unwrap();
    f.store
        .link_project_repository(
            scratch,
            &RepositoryRef::LocalOnly(local_only.id().clone()),
            at(8, 0),
        )
        .unwrap();
    assert!(matches!(
        f.store.resolve_project(a.item().uid()).unwrap(),
        Some(ProjectResolution::Resolved(ProjectAssociation { project, .. })) if project == app
    ));
    assert!(matches!(
        f.store.resolve_project(b.item().uid()).unwrap(),
        Some(ProjectResolution::Resolved(ProjectAssociation { project, .. })) if project == scratch
    ));

    // Seen in clones of two different projects: ambiguous.
    f.store
        .record_commit(f.git, f.git_run, &a, &sighting('a', &local_only))
        .unwrap();
    assert!(matches!(
        f.store.resolve_project(a.item().uid()).unwrap(),
        Some(ProjectResolution::Ambiguous(_))
    ));
    assert!(matches!(
        f.store.link_project_repository(
            app,
            &RepositoryRef::LocalOnly(LocalCloneId::from_worktree_path("Z:\\none").unwrap()),
            at(8, 0)
        ),
        Err(ProjectError::RepositoryNotFound)
    ));
}

#[test]
fn evidence_between_returns_current_revisions_in_order() {
    let mut f = fixture();
    let clone = clone_with("C:\\src\\app", &[]);
    f.store.upsert_local_clone(&clone, at(8, 0)).unwrap();
    f.store
        .record_commit(f.git, f.git_run, &commit('b', 30), &sighting('b', &clone))
        .unwrap();
    f.store
        .record_commit(f.git, f.git_run, &commit('a', 0), &sighting('a', &clone))
        .unwrap();
    record(&mut f, &pull_request(1001, "x"), at(12, 0));
    let window = f
        .store
        .current_evidence_between(at(9, 0), at(9, 0) + Duration::hours(1))
        .unwrap();
    let uids: Vec<&str> = window
        .iter()
        .map(|s| s.revision.item().uid().as_str())
        .collect();
    assert_eq!(
        uids,
        [
            commit('a', 0).item().uid().as_str(),
            commit('b', 30).item().uid().as_str()
        ]
    );
}
