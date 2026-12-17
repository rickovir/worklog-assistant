//! Evidence-model invariants through the public API (ADR-0008).

use chrono::{DateTime, TimeZone, Utc};
use worklog_evidence::{
    Actor, AliasIndex, AliasKind, AliasMatch, ApprovalAttributes, ApprovalSource, AssociationBasis,
    Authorship, COMMON_FIELD_CLASSES, ChangeRequestAttributes, ChangeRequestCommit,
    ChangeRequestState, CommitAttributes, CommitFacts, CommitSha, Committer, Email, EmailIdentity,
    EvidenceAttributes, EvidenceError, EvidenceItem, EvidenceKind, EvidenceRevision,
    EvidenceSyncState, EvidenceUrl, FileChange, GitLabApprovalKey, GitLabInstance, IdentitySet,
    IdentitySource, LocalCloneId, OtherPerson, PrivacyClass, ProjectAlias, ProjectId, ProjectMap,
    ProjectResolution, Provider, RemoteRepositoryKey, RepositoryRef, RequestedReviewer,
    RetentionSettings, ReviewAttributes, ReviewCommentAttributes, ReviewRequestAction,
    ReviewRequestAttributes, RevisionDraft, RevisionOutcome, SubmittedReview, SubmittedReviewState,
    SyncRunId, UpstreamStatus,
};

fn at(hour: u32, minute: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 8, hour, minute, 0)
        .single()
        .expect("valid time")
}

fn sha(c: char) -> CommitSha {
    CommitSha::parse(&c.to_string().repeat(40)).expect("valid sha")
}

fn repo(url: &str) -> RemoteRepositoryKey {
    RemoteRepositoryKey::from_remote_url(url).expect("valid remote")
}

fn remote(url: &str) -> Option<RepositoryRef> {
    Some(RepositoryRef::Remote(repo(url)))
}

fn instance() -> GitLabInstance {
    GitLabInstance::from_base_url("https://scm.example.com").expect("valid instance")
}

fn colleague() -> Actor {
    Actor::Other(OtherPerson::new(Some("colleague"), Some(99)).expect("valid login"))
}

fn identities() -> IdentitySet {
    IdentitySet::new(vec![EmailIdentity {
        email: Email::parse("me@example.com").expect("valid email"),
        source: IdentitySource::GlobalGitConfig,
        enabled: true,
    }])
}

fn bodies_on() -> RetentionSettings {
    RetentionSettings {
        store_own_bodies: true,
        max_age_days: None,
    }
}

fn commit_facts(author_email: &str, body: Option<&str>) -> CommitFacts {
    CommitFacts {
        author_email: author_email.to_owned(),
        author_name: "Me".to_owned(),
        committer_email: "me@example.com".to_owned(),
        committer_name: "Me".to_owned(),
        parents: vec![sha('b')],
        authored_at: at(9, 0),
        committed_at: at(9, 5),
        subject: "Fix overflow".to_owned(),
        body: body.and_then(|text| bodies_on().admit_body(&Actor::Me, text)),
        files: vec![FileChange {
            path: "src/lib.rs".to_owned(),
            lines_added: Some(3),
            lines_removed: Some(1),
        }],
    }
}

fn commit_revision(body: Option<&str>) -> EvidenceRevision {
    let attributes =
        CommitAttributes::from_facts(&identities(), commit_facts("Me@Example.com", body))
            .expect("self-authored");
    EvidenceRevision::new(
        EvidenceItem::commit(&sha('a')),
        RevisionDraft {
            occurred_at: at(9, 0),
            repository: None,
            url: None,
            actor: Actor::Me,
            attributes: EvidenceAttributes::Commit(attributes),
        },
    )
    .expect("valid commit revision")
}

fn change_request(title: &str) -> ChangeRequestAttributes {
    ChangeRequestAttributes {
        number: 4,
        title: title.to_owned(),
        state: ChangeRequestState::Open,
        draft: false,
        created_at: at(10, 0),
        updated_at: at(11, 0),
        closed_at: None,
        merged_at: None,
        source_repository: Some(repo("https://github.com/me/app")),
        source_branch: "fix".to_owned(),
        target_branch: "main".to_owned(),
        requested_reviewers: vec![RequestedReviewer(colleague())],
        commits: vec![
            ChangeRequestCommit {
                sha: sha('a'),
                authorship: Authorship::SelfAuthored,
            },
            ChangeRequestCommit {
                sha: sha('c'),
                authorship: Authorship::OtherAuthored,
            },
        ],
        commits_truncated: false,
        body: None,
    }
}

fn pull_request_revision(title: &str) -> EvidenceRevision {
    EvidenceRevision::new(
        EvidenceItem::github_pull_request(1001),
        RevisionDraft {
            occurred_at: at(10, 0),
            repository: remote("https://github.com/upstream/app"),
            url: Some(
                EvidenceUrl::parse("https://github.com/upstream/app/pull/4").expect("valid url"),
            ),
            actor: Actor::Me,
            attributes: EvidenceAttributes::ChangeRequest(change_request(title)),
        },
    )
    .expect("valid pull request revision")
}

fn review_request_attributes() -> EvidenceAttributes {
    EvidenceAttributes::ReviewRequest(ReviewRequestAttributes {
        change_request: EvidenceItem::github_pull_request(1001).uid().clone(),
        reviewer: RequestedReviewer(colleague()),
        action: ReviewRequestAction::Requested,
    })
}

// ---------------------------------------------------------------- stable identities

#[test]
fn uids_are_deterministic_and_follow_adr_0008() {
    let gitlab = instance();
    let cases = [
        (
            EvidenceItem::commit(&sha('A')),
            "git:commit:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        ),
        (
            EvidenceItem::github_pull_request(7),
            "github:pull_request:7",
        ),
        (EvidenceItem::github_review(8), "github:review:8"),
        (
            EvidenceItem::github_review_comment(9),
            "github:review_comment:9",
        ),
        (
            EvidenceItem::github_issue_comment(9),
            "github:issue_comment:9",
        ),
        (
            EvidenceItem::github_review_request(10),
            "github:review_request:10",
        ),
        (
            EvidenceItem::gitlab_merge_request(&gitlab, 11),
            "gitlab:scm.example.com:merge_request:11",
        ),
        (
            EvidenceItem::gitlab_note(&gitlab, 12),
            "gitlab:scm.example.com:note:12",
        ),
        (
            EvidenceItem::gitlab_approval(&gitlab, 11, 5, GitLabApprovalKey::Note(13)),
            "gitlab:scm.example.com:approval:11:5:13",
        ),
        (
            EvidenceItem::gitlab_approval(&gitlab, 11, 5, GitLabApprovalKey::ApprovedAt(at(9, 30))),
            "gitlab:scm.example.com:approval:11:5:2026-12-08T09:30:00.000Z",
        ),
        (
            EvidenceItem::gitlab_unapproval(&gitlab, 11, 5, 14),
            "gitlab:scm.example.com:unapproval:11:5:14",
        ),
    ];
    for (item, expected) in cases {
        assert_eq!(item.uid().as_str(), expected);
        assert!(item.kind().providers().contains(&item.provider()));
    }
    assert_eq!(
        EvidenceItem::commit(&sha('a')),
        EvidenceItem::commit(&sha('A'))
    );
}

#[test]
fn github_issue_and_review_comments_never_share_a_uid() {
    let review = EvidenceItem::github_review_comment(9);
    let issue = EvidenceItem::github_issue_comment(9);
    assert_ne!(review.uid(), issue.uid());
    assert_eq!(issue.kind(), EvidenceKind::ReviewComment);
    assert_eq!(issue.provider(), Provider::GitHub);
    assert_eq!(issue.external_id(), "9");
    // Both survive a round trip; an issue-comment uid with another kind does not.
    for item in [&review, &issue] {
        let json = serde_json::to_string(item).unwrap();
        assert_eq!(&serde_json::from_str::<EvidenceItem>(&json).unwrap(), item);
    }
    let forged = serde_json::to_string(&issue)
        .unwrap()
        .replace("review_comment\"", "review\"");
    assert!(serde_json::from_str::<EvidenceItem>(&forged).is_err());
}

#[test]
fn equivalent_gitlab_base_urls_give_the_same_uid() {
    let a = GitLabInstance::from_base_url("https://SCM.example.com/").expect("valid");
    let b = GitLabInstance::from_base_url("https://scm.example.com:443").expect("valid");
    let c = GitLabInstance::from_base_url("https://scm.example.com:8443").expect("valid");
    assert_eq!(
        EvidenceItem::gitlab_merge_request(&a, 1),
        EvidenceItem::gitlab_merge_request(&b, 1)
    );
    assert_eq!(
        EvidenceItem::gitlab_merge_request(&c, 1).uid().as_str(),
        "gitlab:scm.example.com:8443:merge_request:1"
    );
}

#[test]
fn content_hash_is_deterministic_and_pinned() {
    let first = commit_revision(Some("Longer explanation"));
    let second = commit_revision(Some("Longer explanation"));
    assert_eq!(first.content_hash(), second.content_hash());
    assert_eq!(first.content_hash().as_str().len(), 64);
    // Pinned: a change to the canonical form must bump REVISION_FORMAT_VERSION.
    assert_eq!(
        commit_revision(None).content_hash().as_str(),
        "d8d672ebadbaf496f2912e47a26a77bcd69be955a0c1a7a9eb9d704c946efe7d"
    );
}

#[test]
fn commits_stored_before_author_and_committer_names_keep_their_hash() {
    // A format-1 commit revision as stored before Stage 4: no authorName, no committer.
    let mut json = serde_json::to_value(commit_revision(None)).unwrap();
    let attributes = json["attributes"].as_object_mut().unwrap();
    assert!(attributes.remove("authorName").is_some());
    assert!(attributes.remove("committer").is_some());
    json["contentHash"] =
        serde_json::json!("4ea33a51512aa16f95b2bd4908794197a130ebf635b98cebb9f67d29f1f94c62");
    let old: EvidenceRevision = serde_json::from_value(json).expect("old hash still verifies");
    let EvidenceAttributes::Commit(commit) = old.attributes() else {
        panic!("a commit")
    };
    assert_eq!(commit.author_name(), None);
    assert_eq!(commit.committer(), None);
}

#[test]
fn a_committer_who_is_not_me_is_kept_without_name_or_email() {
    let mut facts = commit_facts("me@example.com", None);
    facts.committer_email = "maintainer@example.org".to_owned();
    facts.committer_name = "Maintainer".to_owned();
    let attributes = CommitAttributes::from_facts(&identities(), facts).unwrap();
    assert_eq!(attributes.committer(), Some(&Committer::Other));
    let json = serde_json::to_string(&attributes).unwrap();
    assert!(
        !json.contains("maintainer") && !json.contains("Maintainer"),
        "{json}"
    );
    assert_eq!(attributes.author_name(), Some("Me"));
}

#[test]
fn any_content_change_changes_the_hash() {
    assert_ne!(
        pull_request_revision("Fix overflow").content_hash(),
        pull_request_revision("Fix overflow in parser").content_hash()
    );
    assert_ne!(
        commit_revision(None).content_hash(),
        commit_revision(Some("why")).content_hash()
    );
}

// ---------------------------------------------------------------- immutability

#[test]
fn revisions_round_trip_and_reject_tampering() {
    let revision = pull_request_revision("Fix overflow");
    let json = serde_json::to_string(&revision).expect("serialisable");
    let back: EvidenceRevision = serde_json::from_str(&json).expect("round trip");
    assert_eq!(back, revision);

    let tampered = json.replace("Fix overflow", "Something else");
    let err = serde_json::from_str::<EvidenceRevision>(&tampered).expect_err("hash must not match");
    assert!(err.to_string().contains("content hash"), "{err}");

    let future = json.replace("\"formatVersion\":1", "\"formatVersion\":2");
    assert!(serde_json::from_str::<EvidenceRevision>(&future).is_err());
}

#[test]
fn a_stored_item_cannot_change_kind_or_provider() {
    let json =
        serde_json::to_string(&EvidenceItem::github_review_request(5)).expect("serialisable");
    for tampered in [
        json.replace("\"review_request\"", "\"review\""),
        json.replace("\"github\"", "\"gitlab\""),
        json.replace("\"review_request\"", "\"window_activity\""),
    ] {
        assert!(
            serde_json::from_str::<EvidenceItem>(&tampered).is_err(),
            "{tampered}"
        );
    }
    assert!(serde_json::from_str::<EvidenceItem>(&json).is_ok());
}

// ---------------------------------------------------------------- sync state is separate

#[test]
fn resyncing_identical_content_changes_only_sync_state() {
    let revision = pull_request_revision("Fix overflow");
    let hash_before = revision.content_hash().clone();
    let mut state = EvidenceSyncState::first_seen(&revision, SyncRunId(1), at(12, 0));

    let again = pull_request_revision("Fix overflow");
    let stored = [hash_before.clone()];
    assert_eq!(
        RevisionOutcome::decide(&stored, Some(&state.current_revision), &again),
        RevisionOutcome::Unchanged
    );
    state.seen_again(&again, SyncRunId(2), at(13, 0));
    assert_eq!(state.last_seen_run, Some(SyncRunId(2)));
    assert_eq!(again.content_hash(), &hash_before);
}

#[test]
fn revision_outcomes_cover_new_changed_and_reverted_content() {
    let v1 = pull_request_revision("v1");
    let v2 = pull_request_revision("v2");
    assert_eq!(
        RevisionOutcome::decide(&[], None, &v1),
        RevisionOutcome::NewItem
    );
    let stored = [v1.content_hash().clone()];
    assert_eq!(
        RevisionOutcome::decide(&stored, Some(v1.content_hash()), &v2),
        RevisionOutcome::NewRevision
    );
    let stored = [v1.content_hash().clone(), v2.content_hash().clone()];
    let outcome = RevisionOutcome::decide(&stored, Some(v2.content_hash()), &v1);
    assert_eq!(outcome, RevisionOutcome::RevertedToKnown);
    assert!(!outcome.inserts_revision());
}

#[test]
fn items_missing_upstream_are_marked_not_deleted() {
    let revision = pull_request_revision("Fix");
    let mut state = EvidenceSyncState::first_seen(&revision, SyncRunId(1), at(12, 0));
    state.not_seen(at(13, 0));
    state.not_seen(at(14, 0));
    assert_eq!(
        state.upstream,
        UpstreamStatus::NotSeenSince { since: at(13, 0) }
    );
    state.seen_again(&revision, SyncRunId(3), at(15, 0));
    assert_eq!(state.upstream, UpstreamStatus::Present);
}

// ---------------------------------------------------------------- reviews

#[test]
fn a_review_request_can_never_be_stored_as_a_review() {
    let draft = |attributes| RevisionDraft {
        occurred_at: at(10, 30),
        repository: remote("https://github.com/upstream/app"),
        url: None,
        actor: Actor::Me,
        attributes,
    };
    // Request attributes under a review item, and the other way round.
    assert_eq!(
        EvidenceRevision::new(
            EvidenceItem::github_review(1),
            draft(review_request_attributes())
        ),
        Err(EvidenceError::KindMismatch {
            kind: EvidenceKind::Review
        })
    );
    let review = SubmittedReview::from_github("COMMENTED", Some(at(10, 30)))
        .expect("known state")
        .expect("submitted");
    let review_attributes = EvidenceAttributes::Review(ReviewAttributes {
        change_request: EvidenceItem::github_pull_request(1001).uid().clone(),
        review,
        body: None,
    });
    assert!(matches!(
        EvidenceRevision::new(
            EvidenceItem::github_review_request(2),
            draft(review_attributes)
        ),
        Err(EvidenceError::KindMismatch { .. })
    ));
    let request = EvidenceRevision::new(
        EvidenceItem::github_review_request(2),
        draft(review_request_attributes()),
    )
    .expect("valid request");
    assert_eq!(request.item().kind(), EvidenceKind::ReviewRequest);
}

#[test]
fn only_submitted_reviews_exist() {
    assert_eq!(
        SubmittedReview::from_github("PENDING", Some(at(9, 0))),
        Ok(None)
    );
    assert_eq!(SubmittedReview::from_github("APPROVED", None), Ok(None));
    assert_eq!(
        SubmittedReview::from_github("SOMETHING_NEW", Some(at(9, 0))),
        Err(EvidenceError::UnknownReviewState)
    );
    let review = SubmittedReview::from_github("CHANGES_REQUESTED", Some(at(9, 0)))
        .expect("known")
        .expect("submitted");
    assert_eq!(review.state(), SubmittedReviewState::ChangesRequested);
    assert!(
        !SubmittedReviewState::ALL
            .iter()
            .any(|s| s.as_str() == "pending")
    );
}

#[test]
fn a_review_occurs_when_it_is_submitted() {
    let review = SubmittedReview::from_github("APPROVED", Some(at(10, 30)))
        .expect("known")
        .expect("submitted");
    let result = EvidenceRevision::new(
        EvidenceItem::github_review(1),
        RevisionDraft {
            occurred_at: at(10, 31),
            repository: remote("https://github.com/upstream/app"),
            url: None,
            actor: Actor::Me,
            attributes: EvidenceAttributes::Review(ReviewAttributes {
                change_request: EvidenceItem::github_pull_request(1001).uid().clone(),
                review,
                body: None,
            }),
        },
    );
    assert_eq!(result, Err(EvidenceError::ReviewTimeMismatch));
}

#[test]
fn an_unapproval_needs_a_system_note() {
    let gitlab = instance();
    let draft = |source| RevisionDraft {
        occurred_at: at(9, 0),
        repository: remote("https://scm.example.com/team/app"),
        url: None,
        actor: Actor::Me,
        attributes: EvidenceAttributes::Approval(ApprovalAttributes {
            change_request: EvidenceItem::gitlab_merge_request(&gitlab, 11)
                .uid()
                .clone(),
            source,
        }),
    };
    assert_eq!(
        EvidenceRevision::new(
            EvidenceItem::gitlab_unapproval(&gitlab, 11, 5, 3),
            draft(ApprovalSource::CurrentState)
        ),
        Err(EvidenceError::UnapprovalWithoutNote)
    );
    assert!(
        EvidenceRevision::new(
            EvidenceItem::gitlab_unapproval(&gitlab, 11, 5, 3),
            draft(ApprovalSource::SystemNote { note_id: 3 })
        )
        .is_ok()
    );
    assert!(
        EvidenceRevision::new(
            EvidenceItem::gitlab_approval(&gitlab, 11, 5, GitLabApprovalKey::ApprovedAt(at(9, 0))),
            draft(ApprovalSource::CurrentState)
        )
        .is_ok()
    );
}

// ---------------------------------------------------------------- authorship

#[test]
fn commits_by_other_identities_are_never_evidence() {
    // A cherry-pick you committed of someone else's work: only the author counts.
    assert_eq!(
        CommitAttributes::from_facts(&identities(), commit_facts("colleague@example.com", None)),
        Err(EvidenceError::NotSelfAuthored)
    );
    let disabled = IdentitySet::new(vec![EmailIdentity {
        email: Email::parse("me@example.com").expect("valid"),
        source: IdentitySource::Manual,
        enabled: false,
    }]);
    assert_eq!(
        CommitAttributes::from_facts(&disabled, commit_facts("me@example.com", None)),
        Err(EvidenceError::NotSelfAuthored)
    );
}

#[test]
fn a_commit_is_yours_and_carries_no_repository() {
    let attributes = || {
        EvidenceAttributes::Commit(
            CommitAttributes::from_facts(&identities(), commit_facts("me@example.com", None))
                .expect("mine"),
        )
    };
    let draft = |actor, repository| RevisionDraft {
        occurred_at: at(9, 0),
        repository,
        url: None,
        actor,
        attributes: attributes(),
    };
    assert_eq!(
        EvidenceRevision::new(EvidenceItem::commit(&sha('a')), draft(colleague(), None)),
        Err(EvidenceError::ActorNotAllowed {
            kind: EvidenceKind::Commit
        })
    );
    assert_eq!(
        EvidenceRevision::new(
            EvidenceItem::commit(&sha('a')),
            draft(Actor::Me, remote("https://github.com/me/app"))
        ),
        Err(EvidenceError::RepositoryNotAllowed {
            kind: EvidenceKind::Commit
        })
    );
}

#[test]
fn provider_evidence_needs_a_remote_repository() {
    let local = Some(RepositoryRef::LocalOnly(
        LocalCloneId::from_worktree_path("C:\\scratch").expect("valid"),
    ));
    for repository in [None, local] {
        let result = EvidenceRevision::new(
            EvidenceItem::github_pull_request(1),
            RevisionDraft {
                occurred_at: at(10, 0),
                repository,
                url: None,
                actor: Actor::Me,
                attributes: EvidenceAttributes::ChangeRequest(change_request("x")),
            },
        );
        assert_eq!(
            result,
            Err(EvidenceError::RemoteRepositoryRequired {
                kind: EvidenceKind::PullRequest
            })
        );
    }
}

// ---------------------------------------------------------------- privacy

#[test]
fn every_kind_declares_its_privacy_classes() {
    for kind in EvidenceKind::ALL {
        assert!(!kind.providers().is_empty(), "{kind}");
        let fields = kind.field_classes();
        assert!(!fields.is_empty(), "{kind}");
        let has_body = fields.iter().any(|f| f.field == "body");
        let max = kind.max_privacy_class();
        assert_eq!(has_body, max == PrivacyClass::Content, "{kind}");
        if has_body {
            assert!(
                fields
                    .iter()
                    .any(|f| f.field == "body" && f.class == PrivacyClass::Content)
            );
        }
    }
    assert!(
        COMMON_FIELD_CLASSES
            .iter()
            .all(|f| f.class != PrivacyClass::Content)
    );
}

#[test]
fn revision_privacy_class_reflects_the_fields_present() {
    assert_eq!(
        commit_revision(None).privacy_class(),
        PrivacyClass::Descriptive
    );
    assert_eq!(
        commit_revision(Some("details")).privacy_class(),
        PrivacyClass::Content
    );
    assert_eq!(
        pull_request_revision("x").privacy_class(),
        PrivacyClass::Descriptive
    );
}

#[test]
fn other_peoples_bodies_are_rejected_even_if_constructed() {
    let my_body = bodies_on()
        .admit_body(&Actor::Me, "my words")
        .expect("admitted");
    let result = EvidenceRevision::new(
        EvidenceItem::github_review_comment(3),
        RevisionDraft {
            occurred_at: at(10, 0),
            repository: remote("https://github.com/upstream/app"),
            url: None,
            actor: colleague(),
            attributes: EvidenceAttributes::ReviewComment(ReviewCommentAttributes {
                change_request: EvidenceItem::github_pull_request(1001).uid().clone(),
                review: None,
                in_reply_to: None,
                discussion: None,
                path: Some("src/lib.rs".to_owned()),
                line: Some(10),
                updated_at: None,
                body: Some(my_body),
            }),
        },
    );
    assert_eq!(
        result,
        Err(EvidenceError::BodyNotAllowed {
            kind: EvidenceKind::ReviewComment
        })
    );
}

#[test]
fn other_people_are_recorded_without_email() {
    assert_eq!(
        OtherPerson::new(Some("someone@example.com"), None),
        Err(EvidenceError::InvalidLogin)
    );
    let revision = pull_request_revision("x");
    let json = serde_json::to_string(&revision).expect("serialisable");
    assert!(!json.contains('@'), "{json}");
}

#[test]
fn evidence_urls_are_https_without_credentials() {
    assert!(EvidenceUrl::parse("https://github.com/o/r/pull/1").is_ok());
    for bad in [
        "http://github.com/o/r",
        "https://user:token@github.com/o/r",
        "javascript:alert(1)",
        "https://",
        "https://github.com/o r",
    ] {
        assert!(EvidenceUrl::parse(bad).is_err(), "{bad}");
    }
}

#[test]
fn serde_text_equals_the_stored_text_for_every_enum() {
    fn check<T>(values: &[T])
    where
        T: serde::Serialize
            + serde::de::DeserializeOwned
            + std::fmt::Display
            + PartialEq
            + std::fmt::Debug,
    {
        for value in values {
            let json = serde_json::to_string(value).expect("serialisable");
            assert_eq!(json, format!("\"{value}\""));
            assert_eq!(
                &serde_json::from_str::<T>(&json).expect("round trip"),
                value
            );
        }
    }
    check(Provider::ALL);
    check(EvidenceKind::ALL);
    check(PrivacyClass::ALL);
    check(Authorship::ALL);
    check(ChangeRequestState::ALL);
    check(ReviewRequestAction::ALL);
    check(SubmittedReviewState::ALL);
    check(worklog_evidence::HostedProvider::ALL);
}

#[test]
fn window_activity_is_never_a_stored_item() {
    assert!(!EvidenceKind::WindowActivity.is_stored());
    assert_eq!(
        EvidenceKind::WindowActivity.providers(),
        &[Provider::WindowsActivity]
    );
    assert!(
        EvidenceKind::ALL
            .iter()
            .filter(|k| **k != EvidenceKind::WindowActivity)
            .all(|k| k.is_stored())
    );
}

// ---------------------------------------------------------------- project associations

#[test]
fn a_pull_request_from_a_fork_belongs_to_the_targets_project() {
    let mut map = ProjectMap::default();
    map.link_repository(
        ProjectId(1),
        RepositoryRef::Remote(repo("https://github.com/upstream/app")),
    );
    map.link_repository(
        ProjectId(2),
        RepositoryRef::Remote(repo("https://github.com/me/app")),
    );
    let revision = pull_request_revision("x");
    let hash = revision.content_hash().clone();
    match map.resolve(&revision, &[]) {
        ProjectResolution::Resolved(association) => {
            assert_eq!(association.project, ProjectId(1));
            assert_eq!(
                association.basis,
                AssociationBasis::Repository(RepositoryRef::Remote(repo(
                    "https://github.com/upstream/app"
                )))
            );
        }
        other => panic!("expected resolved, got {other:?}"),
    }
    // Interpretation never touches the source evidence.
    assert_eq!(revision.content_hash(), &hash);
}

#[test]
fn manual_override_wins_and_ambiguity_is_kept() {
    let fork = RepositoryRef::Remote(repo("https://github.com/me/app"));
    let original = RepositoryRef::Remote(repo("https://github.com/upstream/app"));
    let mut map = ProjectMap::default();
    map.link_repository(ProjectId(1), original.clone());
    map.link_repository(ProjectId(2), fork.clone());
    let commit = commit_revision(None);

    // Seen in a clone whose remotes are the fork and the original: two projects.
    let sightings = [fork.clone(), original.clone()];
    assert_eq!(
        map.resolve(&commit, &sightings),
        ProjectResolution::Ambiguous([ProjectId(1), ProjectId(2)].into())
    );
    assert_eq!(map.resolve(&commit, &[]), ProjectResolution::Unresolved);
    assert!(matches!(
        map.resolve(&commit, &[original]),
        ProjectResolution::Resolved(a) if a.project == ProjectId(1)
    ));

    map.set_override(commit.item().uid().clone(), ProjectId(3));
    assert!(matches!(
        map.resolve(&commit, &sightings),
        ProjectResolution::Resolved(a) if a.project == ProjectId(3) && a.basis == AssociationBasis::ManualOverride
    ));
}

fn alias(kind: AliasKind, value: &str) -> ProjectAlias {
    ProjectAlias::new(kind, value).expect("valid alias")
}

#[test]
fn aliases_are_validated_and_normalised() {
    assert_eq!(alias(AliasKind::Name, "  Acme API ").key(), "acme api");
    assert_eq!(alias(AliasKind::Name, "acme-api").key(), "acme api");
    assert_eq!(alias(AliasKind::Name, "ACME_API").value(), "ACME_API");
    assert_eq!(alias(AliasKind::Folder, "Ácme.Web").key(), "ácme.web");
    assert_eq!(alias(AliasKind::TitleKeyword, "Billing").key(), "billing");
    for (kind, value) in [
        (AliasKind::Name, "   "),
        (AliasKind::Name, "--"),
        (AliasKind::Folder, r"C:\work\acme"),
        (AliasKind::Folder, "work/acme"),
        (AliasKind::Folder, ".."),
        (AliasKind::TitleKeyword, "ui"),
        (AliasKind::TitleKeyword, "a b"),
    ] {
        assert!(
            matches!(
                ProjectAlias::new(kind, value),
                Err(EvidenceError::InvalidAlias { .. })
            ),
            "{kind} {value:?} must be rejected"
        );
    }
    assert!(ProjectAlias::new(AliasKind::Name, &"x".repeat(101)).is_err());
    assert_eq!(
        "title_keyword".parse::<AliasKind>(),
        Ok(AliasKind::TitleKeyword)
    );
}

#[test]
fn alias_matching_is_exact_per_kind_and_ambiguity_is_not_decided() {
    let mut index = AliasIndex::default();
    index.add(ProjectId(1), alias(AliasKind::Name, "Acme API"));
    index.add(ProjectId(1), alias(AliasKind::Folder, "acme"));
    index.add(ProjectId(1), alias(AliasKind::TitleKeyword, "acme billing"));
    index.add(ProjectId(2), alias(AliasKind::Folder, "web"));
    index.add(ProjectId(3), alias(AliasKind::TitleKeyword, "billing"));

    // Names: the whole name, word for word.
    assert_eq!(
        index.match_name("acme_api"),
        AliasMatch::One {
            project: ProjectId(1),
            alias: "Acme API".to_owned()
        }
    );
    assert_eq!(index.match_name("acme-api-v2"), AliasMatch::None);
    // A folder alias is not a name alias.
    assert_eq!(index.match_name("web"), AliasMatch::None);

    // Folders: any folder of the path, ignoring case; never part of a folder name.
    assert!(matches!(
        index.match_folders(&[r"C:\Work\ACME\api".to_owned()]),
        AliasMatch::One {
            project: ProjectId(1),
            ..
        }
    ));
    assert_eq!(
        index.match_folders(&[r"C:\Work\acme-tools".to_owned()]),
        AliasMatch::None
    );
    assert_eq!(
        index.match_folders(&[r"\\?\C:\work\acme\web".to_owned()]),
        AliasMatch::Ambiguous([ProjectId(1), ProjectId(2)].into())
    );

    // Titles: the keyword as a phrase of whole words.
    assert_eq!(
        index.match_title("ACME-Billing – invoice.rs – Visual Studio Code"),
        AliasMatch::Ambiguous([ProjectId(1), ProjectId(3)].into())
    );
    assert!(matches!(
        index.match_title("billing report.xlsx - Excel"),
        AliasMatch::One {
            project: ProjectId(3),
            ..
        }
    ));
    assert_eq!(index.match_title("Rebilling notes"), AliasMatch::None);
}

#[test]
fn folder_aliases_resolve_commits_only_when_no_repository_is_linked() {
    let upstream = RepositoryRef::Remote(repo("https://github.com/upstream/app"));
    let unlinked = RepositoryRef::Remote(repo("https://example.com/me/tools"));
    let mut map = ProjectMap::default();
    map.link_repository(ProjectId(1), upstream.clone());
    map.add_alias(ProjectId(2), alias(AliasKind::Folder, "tools"));
    map.add_alias(ProjectId(3), alias(AliasKind::Folder, "work"));
    let commit = commit_revision(None);
    let tools = [r"C:\src\tools".to_owned()];

    // A linked repository wins over a matching folder alias.
    assert!(matches!(
        map.resolve_with_folders(&commit, std::slice::from_ref(&upstream), &tools),
        ProjectResolution::Resolved(a) if a.project == ProjectId(1)
    ));
    // No linked repository: exactly one folder alias resolves it.
    assert!(matches!(
        map.resolve_with_folders(&commit, std::slice::from_ref(&unlinked), &tools),
        ProjectResolution::Resolved(a)
            if a.project == ProjectId(2) && a.basis == AssociationBasis::FolderAlias("tools".to_owned())
    ));
    // Folder aliases of two projects match: ambiguous, nothing chosen.
    assert_eq!(
        map.resolve_with_folders(
            &commit,
            std::slice::from_ref(&unlinked),
            &[r"D:\work\tools".to_owned()]
        ),
        ProjectResolution::Ambiguous([ProjectId(2), ProjectId(3)].into())
    );
    // Without folders (or through `resolve`), aliases play no part.
    assert_eq!(
        map.resolve(&commit, &[unlinked]),
        ProjectResolution::Unresolved
    );
    // Only commits are resolved through folders.
    let pull_request = pull_request_revision("x");
    let mut no_links = ProjectMap::default();
    no_links.add_alias(ProjectId(2), alias(AliasKind::Folder, "tools"));
    assert_eq!(
        no_links.resolve_with_folders(&pull_request, &[], &tools),
        ProjectResolution::Unresolved
    );
    // A manual override still wins.
    map.set_override(commit.item().uid().clone(), ProjectId(9));
    assert!(matches!(
        map.resolve_with_folders(&commit, &[], &[r"D:\work\tools".to_owned()]),
        ProjectResolution::Resolved(a) if a.project == ProjectId(9)
    ));
}

// ---------------------------------------------------------------- GitLab review activity

/// A GitLab merge request where nobody was ever recorded as a requested reviewer.
fn gitlab_merge_request_without_reviewers(gitlab: &GitLabInstance) -> EvidenceRevision {
    let mut attributes = change_request("Add export");
    attributes.requested_reviewers.clear();
    attributes.source_repository = None;
    EvidenceRevision::new(
        EvidenceItem::gitlab_merge_request(gitlab, 11),
        RevisionDraft {
            occurred_at: at(10, 0),
            repository: remote("https://scm.example.com/team/app"),
            url: None,
            actor: colleague(),
            attributes: EvidenceAttributes::ChangeRequest(attributes),
        },
    )
    .expect("valid merge request")
}

#[test]
fn gitlab_review_activity_is_collected_without_any_review_request() {
    let gitlab = instance();
    let merge_request = gitlab_merge_request_without_reviewers(&gitlab);
    let mr_uid = merge_request.item().uid().clone();
    let repository = remote("https://scm.example.com/team/app");
    let draft = |occurred_at, attributes| RevisionDraft {
        occurred_at,
        repository: repository.clone(),
        url: None,
        actor: Actor::Me,
        attributes,
    };

    let discussion_note = EvidenceRevision::new(
        EvidenceItem::gitlab_note(&gitlab, 501),
        draft(
            at(11, 0),
            EvidenceAttributes::ReviewComment(ReviewCommentAttributes {
                change_request: mr_uid.clone(),
                review: None,
                in_reply_to: None,
                discussion: Some("6a9c1750b37d513a43987b574953fceb50b03ce7".to_owned()),
                path: Some("src/export.rs".to_owned()),
                line: Some(12),
                updated_at: None,
                body: None,
            }),
        ),
    )
    .expect("a note needs no review request");
    let approval = EvidenceRevision::new(
        EvidenceItem::gitlab_approval(&gitlab, 11, 7, GitLabApprovalKey::Note(502)),
        draft(
            at(11, 5),
            EvidenceAttributes::Approval(ApprovalAttributes {
                change_request: mr_uid.clone(),
                source: ApprovalSource::SystemNote { note_id: 502 },
            }),
        ),
    )
    .expect("an approval needs no review request");
    let unapproval = EvidenceRevision::new(
        EvidenceItem::gitlab_unapproval(&gitlab, 11, 7, 503),
        draft(
            at(11, 10),
            EvidenceAttributes::Approval(ApprovalAttributes {
                change_request: mr_uid,
                source: ApprovalSource::SystemNote { note_id: 503 },
            }),
        ),
    )
    .expect("an unapproval needs no review request");

    // Four distinct things: requested reviewers (MR attribute), a discussion note, an
    // approval and an unapproval, each with its own kind and uid.
    let kinds: Vec<EvidenceKind> = [&discussion_note, &approval, &unapproval]
        .iter()
        .map(|r| r.item().kind())
        .collect();
    assert_eq!(
        kinds,
        [
            EvidenceKind::ReviewComment,
            EvidenceKind::Approval,
            EvidenceKind::Unapproval
        ]
    );
    assert!(kinds.iter().all(|k| k.is_review_activity()));
    assert!(!EvidenceKind::ReviewRequest.is_review_activity());
    assert!(!EvidenceKind::MergeRequest.is_review_activity());
    assert_ne!(approval.item().uid(), unapproval.item().uid());
}

#[test]
fn currently_requested_gitlab_reviewers_are_not_review_activity() {
    let gitlab = instance();
    let mut attributes = change_request("Add export");
    attributes.requested_reviewers = vec![RequestedReviewer(Actor::Me)];
    let merge_request = EvidenceRevision::new(
        EvidenceItem::gitlab_merge_request(&gitlab, 12),
        RevisionDraft {
            occurred_at: at(10, 0),
            repository: remote("https://scm.example.com/team/app"),
            url: None,
            actor: colleague(),
            attributes: EvidenceAttributes::ChangeRequest(attributes),
        },
    )
    .expect("valid merge request");
    // Being requested is recorded on the merge request only; it creates no activity item.
    assert_eq!(merge_request.item().kind(), EvidenceKind::MergeRequest);
    assert!(!merge_request.item().kind().is_review_activity());
    match merge_request.attributes() {
        EvidenceAttributes::ChangeRequest(a) => {
            assert_eq!(a.requested_reviewers, vec![RequestedReviewer(Actor::Me)]);
        }
        other => panic!("unexpected attributes {other:?}"),
    }
}
