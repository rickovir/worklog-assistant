//! GitLab sync against a scripted instance (no network): what is collected, reviewer
//! requests versus reviews, approvals across versions, deduplication, pagination, rate
//! limits, permission failures, interruption, removal, provenance, multiple instances
//! and non-default ports.
#![expect(clippy::unwrap_used, reason = "tests fail loudly")]

mod common;

use common::*;
use serde_json::json;
use worklog_evidence::{
    Actor, ApprovalSource, Authorship, Email, EvidenceAttributes, EvidenceItem, EvidenceKind,
    GitLabApprovalKey, GitLabInstance, IdentitySource, ProjectResolution, RepositoryRef,
    RetentionSettings, SyncRunStatus, UpstreamStatus,
};
use worklog_http::HttpError;

const MY_COMMIT: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const THEIR_COMMIT: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn at(text: &str) -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::parse_from_rfc3339(text)
        .unwrap()
        .with_timezone(&chrono::Utc)
}

fn mr_uid(id: u64) -> worklog_evidence::EvidenceUid {
    EvidenceItem::gitlab_merge_request(&instance(), id)
        .uid()
        .clone()
}

fn note_uid(id: u64) -> worklog_evidence::EvidenceUid {
    EvidenceItem::gitlab_note(&instance(), id).uid().clone()
}

/// Four merge requests:
/// 1. mine, with a colleague's question and my answer in a thread, a colleague's
///    approval, and one commit each;
/// 2. a colleague's, with me as a requested reviewer and nothing else;
/// 3. a colleague's, with my diff comment and my approval (and its system note);
/// 4. a colleague's, unrelated to me.
fn standard(world: &mut World) {
    world
        .store
        .add_git_identities(
            &[(
                Email::parse("me@corp.example").unwrap(),
                IdentitySource::GlobalGitConfig,
            )],
            now(),
        )
        .unwrap();
    let g = &world.gitlab;
    g.on(
        &mrs_path(),
        ok(json!([
            mr(1001, 1, ME, &hours_ago(1), &[]),
            mr(1002, 2, COLLEAGUE, &hours_ago(2), &[ME]),
            mr(1003, 3, COLLEAGUE, &hours_ago(3), &[]),
            mr(1004, 4, COLLEAGUE, &hours_ago(4), &[COLLEAGUE]),
        ])),
    );
    g.on(
        &mr_path(1, "discussions"),
        ok(json!([thread(
            "d1",
            vec![
                note(3001, COLLEAGUE, "their question", &hours_ago(1)),
                note(3002, ME, "my answer", &hours_ago(1)),
            ]
        )])),
    );
    g.on(
        &mr_path(1, "approvals"),
        ok(approved_by(&[(COLLEAGUE, Some(&hours_ago(1)))])),
    );
    g.on(
        &mr_path(1, "commits"),
        ok(json!([
            { "id": MY_COMMIT, "title": "x", "author_email": "me@corp.example" },
            { "id": THEIR_COMMIT, "title": "y", "author_email": COLLEAGUE_EMAIL },
        ])),
    );
    quiet_mr(g, 2);
    let mut remark = note(3101, ME, "my remark", &hours_ago(3));
    remark["type"] = json!("DiffNote");
    remark["position"] = json!({ "base_sha": "x", "new_path": "src/lib.rs", "old_path": "src/lib.rs",
                                 "new_line": 10, "old_line": null });
    g.on(
        &mr_path(3, "discussions"),
        ok(json!([
            single("d3", remark),
            single(
                "d4",
                system(3102, ME, "approved this merge request", &hours_ago(3))
            ),
        ])),
    );
    g.on(
        &mr_path(3, "approvals"),
        ok(approved_by(&[(ME, Some(&hours_ago(3)))])),
    );
    g.on(&mr_path(3, "commits"), ok(json!([])));
    g.on(
        &mr_path(4, "discussions"),
        ok(json!([single(
            "d5",
            note(3201, COLLEAGUE, "unrelated", &hours_ago(4))
        )])),
    );
    g.on(&mr_path(4, "approvals"), ok(approved_by(&[])));
}

#[test]
fn first_sync_keeps_my_work_and_never_turns_a_reviewer_into_a_review() {
    let mut world = World::new();
    standard(&mut world);
    let report = world.sync();
    assert_eq!(report.status, SyncRunStatus::Ok, "{report:?}");
    assert_eq!(report.gitlab_version.as_deref(), Some("19.5.8-ee"));
    assert!(
        report.approval_history,
        "wording confirmed by merge request 3"
    );
    let project = &report.projects[0];
    assert_eq!(project.merge_requests_seen, 4);
    assert_eq!(project.merge_requests_kept, 3);
    // 30-day backfill.
    assert_eq!(
        *world.gitlab.updated_after.lock().unwrap(),
        vec![
            (now() - chrono::Duration::days(30)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
        ]
    );
    // The unrelated merge request's commits are never read.
    assert_eq!(world.gitlab.count(&mr_path(4, "commits")), 0);

    let approval = EvidenceItem::gitlab_approval(
        &instance(),
        1003,
        ME,
        GitLabApprovalKey::ApprovedAt(at(&hours_ago(3))),
    )
    .uid()
    .clone();
    let mut expected: Vec<String> = [
        mr_uid(1001),
        mr_uid(1002),
        mr_uid(1003),
        note_uid(3002),
        note_uid(3101),
        approval.clone(),
    ]
    .iter()
    .map(|u| u.as_str().to_owned())
    .collect();
    expected.sort();
    assert_eq!(world.uids(), expected);
    assert!(world.of_kind(EvidenceKind::Review).is_empty(), "no reviews");
    assert!(world.of_kind(EvidenceKind::ReviewRequest).is_empty());
    assert!(
        world.of_kind(EvidenceKind::Commit).is_empty(),
        "Local Git owns commits"
    );

    // Merge request 2: I am requested, which is recorded as a request only.
    let two = world
        .store
        .current_evidence(&mr_uid(1002))
        .unwrap()
        .unwrap();
    let EvidenceAttributes::ChangeRequest(attrs) = two.revision.attributes() else {
        panic!("change request");
    };
    assert_eq!(attrs.requested_reviewers.len(), 1);
    assert_eq!(attrs.requested_reviewers[0].0, Actor::Me);
    assert!(matches!(two.revision.actor(), Actor::Other(_)));

    // Merge request 1: mine, with commit authorship from my identities.
    let one = world
        .store
        .current_evidence(&mr_uid(1001))
        .unwrap()
        .unwrap();
    assert_eq!(*one.revision.actor(), Actor::Me);
    let EvidenceAttributes::ChangeRequest(attrs) = one.revision.attributes() else {
        panic!("change request");
    };
    assert_eq!(attrs.number, 1);
    assert_eq!(attrs.commits.len(), 2);
    assert_eq!(attrs.commits[0].authorship, Authorship::SelfAuthored);
    assert_eq!(attrs.commits[1].authorship, Authorship::OtherAuthored);
    assert_eq!(attrs.body, None, "bodies are off by default");
    assert_eq!(
        one.revision.repository(),
        Some(&RepositoryRef::Remote(key(PROJECT)))
    );

    // My reply in a thread, and my diff comment.
    let reply = world
        .store
        .current_evidence(&note_uid(3002))
        .unwrap()
        .unwrap();
    let EvidenceAttributes::ReviewComment(c) = reply.revision.attributes() else {
        panic!("comment");
    };
    assert_eq!(c.change_request, mr_uid(1001));
    assert_eq!(c.in_reply_to.as_ref(), Some(&note_uid(3001)));
    assert_eq!(c.discussion.as_deref(), Some("d1"));
    assert_eq!(c.body, None);
    let remark = world
        .store
        .current_evidence(&note_uid(3101))
        .unwrap()
        .unwrap();
    let EvidenceAttributes::ReviewComment(c) = remark.revision.attributes() else {
        panic!("comment");
    };
    assert_eq!(c.path.as_deref(), Some("src/lib.rs"));
    assert_eq!(c.line, Some(10));
    assert_eq!(c.discussion, None, "a single comment is not a thread");
    assert_eq!(c.in_reply_to, None);
    assert_eq!(
        remark.revision.url().map(|u| u.as_str()),
        Some("https://scm.example.com:8443/gitlab/acme/app/-/merge_requests/3#note_3101")
    );

    // My approval, timed by approved_at, from the current state.
    let stored = world.store.current_evidence(&approval).unwrap().unwrap();
    let EvidenceAttributes::Approval(a) = stored.revision.attributes() else {
        panic!("approval");
    };
    assert_eq!(a.source, ApprovalSource::CurrentState);
    assert_eq!(stored.revision.occurred_at(), at(&hours_ago(3)));
    assert!(
        world.gitlab.unknown.lock().unwrap().is_empty(),
        "{:?}",
        world.gitlab.unknown
    );
    assert!(
        world
            .gitlab
            .tokens
            .lock()
            .unwrap()
            .iter()
            .all(|t| t == TOKEN),
        "the connection's token on every request"
    );
}

#[test]
fn repeated_syncs_add_nothing_and_read_only_what_changed() {
    let mut world = World::new();
    standard(&mut world);
    world.sync();
    let before = world.uids();
    // Confirming the approval wording re-reads from the floor once.
    world.gitlab.clear_requests();
    let second = world.sync();
    assert_eq!(second.projects[0].revisions_added, 0);
    assert_eq!(world.uids(), before);
    world.gitlab.clear_requests();
    let third = world.sync();
    assert_eq!(third.status, SyncRunStatus::Ok);
    assert_eq!(third.projects[0].revisions_added, 0);
    assert_eq!(world.uids(), before);
    // Newest updated_at (one hour ago) minus ten minutes of overlap.
    assert_eq!(
        *world.gitlab.updated_after.lock().unwrap(),
        vec![
            (now() - chrono::Duration::minutes(70))
                .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
        ]
    );
    for uid in [mr_uid(1001), note_uid(3002)] {
        assert_eq!(world.store.evidence_observations(&uid).unwrap().len(), 1);
    }
}

#[test]
fn pagination_follows_next_page_headers_on_every_listing() {
    let mut world = World::new();
    world.gitlab.on(
        &mrs_path(),
        page(json!([mr(1001, 1, ME, &hours_ago(1), &[])]), Some(2)),
    );
    world.gitlab.on(
        &format!("{}&page=2", mrs_path()),
        page(json!([mr(1002, 2, ME, &hours_ago(2), &[])]), None),
    );
    for iid in [1, 2] {
        quiet_mr(&world.gitlab, iid);
    }
    world.gitlab.set(
        &mr_path(1, "discussions"),
        page(
            json!([single("a", note(3001, ME, "one", &hours_ago(1)))]),
            Some(2),
        ),
    );
    world.gitlab.on(
        &format!("{}&page=2", mr_path(1, "discussions")),
        page(
            json!([single("b", note(3002, ME, "two", &hours_ago(1)))]),
            Some(3),
        ),
    );
    world.gitlab.on(
        &format!("{}&page=3", mr_path(1, "discussions")),
        page(json!([]), None),
    );
    let report = world.sync();
    assert_eq!(report.status, SyncRunStatus::Ok, "{report:?}");
    let uids = world.uids();
    for uid in [mr_uid(1001), mr_uid(1002), note_uid(3001), note_uid(3002)] {
        assert!(uids.contains(&uid.as_str().to_owned()), "{uid}");
    }
}

#[test]
fn a_page_limit_leaves_the_project_partial_and_the_cursor_unmoved() {
    let mut world = World::new();
    world.options.max_merge_request_pages = 1;
    world.gitlab.on(
        &mrs_path(),
        page(json!([mr(1001, 1, ME, &hours_ago(1), &[])]), Some(2)),
    );
    quiet_mr(&world.gitlab, 1);
    let report = world.sync();
    assert_eq!(report.status, SyncRunStatus::Partial);
    assert_eq!(report.projects[0].error_code.as_deref(), Some("incomplete"));
    assert_eq!(world.uids().len(), 1, "what was read is kept");
    world.gitlab.clear_requests();
    world.sync();
    let floor =
        (now() - chrono::Duration::days(30)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    assert_eq!(*world.gitlab.updated_after.lock().unwrap(), vec![floor]);
}

#[test]
fn rate_limits_are_waited_out_within_the_budget() {
    let mut world = World::new();
    world.gitlab.on(
        &mrs_path(),
        status(
            429,
            &[("Retry-After", "20"), ("RateLimit-Remaining", "0")],
            json!({ "message": "Retry later" }),
        ),
    );
    world.gitlab.on(
        &mrs_path(),
        ok(json!([mr(1001, 1, ME, &hours_ago(1), &[])])),
    );
    quiet_mr(&world.gitlab, 1);
    let report = world.sync();
    assert_eq!(report.status, SyncRunStatus::Ok, "{report:?}");
    assert_eq!(
        *world.waiter.waits.borrow(),
        vec![std::time::Duration::from_secs(20)]
    );
    assert_eq!(world.uids().len(), 1);
}

#[test]
fn a_long_rate_limit_stops_the_sync_and_moves_no_cursor() {
    let mut world = World::new();
    let reset = (now() + chrono::Duration::hours(1)).timestamp().to_string();
    world.gitlab.set(
        &mrs_path(),
        status(
            429,
            &[("RateLimit-Remaining", "0"), ("RateLimit-Reset", &reset)],
            json!({ "message": "Retry later" }),
        ),
    );
    let report = world.sync();
    assert_eq!(report.status, SyncRunStatus::Failed);
    assert_eq!(report.error_code.as_deref(), Some("rate_limited"));
    assert!(world.waiter.waits.borrow().is_empty(), "too long to wait");
    assert!(
        world
            .store
            .sync_cursor(world.source, &format!("gitlab:project:{PROJECT_ID}"))
            .unwrap()
            .is_none()
    );
}

fn second_project(world: &mut World) {
    world
        .store
        .add_source_repository(world.source, &key("acme/other"), now())
        .unwrap();
}

#[test]
fn a_missing_read_api_scope_stops_every_project() {
    let mut world = World::new();
    world
        .store
        .add_source_repository(world.source, &key("acme/other"), now())
        .unwrap();
    world.gitlab.set(
        &format!("/projects/{}", PROJECT.replace('/', "%2F")),
        status(
            403,
            &[("WWW-Authenticate", "Bearer realm=\"\", error=\"insufficient_scope\"")],
            json!({ "error": "insufficient_scope",
                    "error_description": "The request requires higher privileges than provided by the access token.",
                    "scope": "api read_api" }),
        ),
    );
    let report = world.sync();
    assert_eq!(report.status, SyncRunStatus::Failed);
    assert_eq!(report.error_code.as_deref(), Some("insufficient_scope"));
    assert!(report.error_detail.unwrap().contains("read_api"));
    assert!(
        report
            .projects
            .iter()
            .all(|p| p.error_code.as_deref() == Some("insufficient_scope"))
    );
    assert_eq!(world.gitlab.count("/projects/acme%2Fother"), 0, "stopped");
}

#[test]
fn a_forbidden_or_missing_project_fails_alone() {
    let mut world = World::new();
    second_project(&mut world);
    world.gitlab.set(
        "/projects/acme%2Fother",
        status(403, &[], json!({ "message": "403 Forbidden" })),
    );
    world.gitlab.on(
        &mrs_path(),
        ok(json!([mr(1001, 1, ME, &hours_ago(1), &[])])),
    );
    quiet_mr(&world.gitlab, 1);
    let report = world.sync();
    assert_eq!(report.status, SyncRunStatus::Partial);
    let other = report
        .projects
        .iter()
        .find(|p| p.key == key("acme/other"))
        .unwrap();
    assert_eq!(other.error_code.as_deref(), Some("forbidden"));
    assert!(other.error_detail.as_ref().unwrap().contains("Reporter"));
    let app = report
        .projects
        .iter()
        .find(|p| p.key == key(PROJECT))
        .unwrap();
    assert_eq!(app.status, SyncRunStatus::Ok);
    assert_eq!(world.uids().len(), 1);
    let statuses = world.store.source_repositories(world.source).unwrap();
    assert!(statuses.iter().any(|s| s.key == key("acme/other")));
}

#[test]
fn a_rejected_token_or_another_account_stops_every_project() {
    let mut world = World::new();
    world.gitlab.set(
        "/user",
        status(401, &[], json!({ "message": "401 Unauthorized" })),
    );
    let report = world.sync();
    assert_eq!(report.status, SyncRunStatus::Failed);
    assert_eq!(report.error_code.as_deref(), Some("unauthorized"));
    assert!(report.error_detail.unwrap().contains("read_api"));
    assert_eq!(world.gitlab.count("/projects"), 0);

    world.gitlab.set("/user", ok(user(COLLEAGUE)));
    let report = world.sync();
    assert_eq!(report.error_code.as_deref(), Some("account_mismatch"));
    assert_eq!(world.gitlab.count("/projects"), 0);
}

#[test]
fn an_interrupted_sync_resumes_without_duplicates() {
    let mut world = World::new();
    standard(&mut world);
    // Merge request 1 (the newest, read last) keeps failing.
    world.gitlab.set(
        &mr_path(1, "discussions"),
        status(502, &[], json!({ "message": "502 Bad Gateway" })),
    );
    let report = world.sync();
    assert_eq!(report.status, SyncRunStatus::Partial, "{report:?}");
    assert_eq!(
        report.projects[0].error_code.as_deref(),
        Some("server_error")
    );
    assert_eq!(world.waiter.waits.borrow().len(), 3, "retried with backoff");
    let partial = world.uids();
    assert!(partial.contains(&mr_uid(1003).as_str().to_owned()));
    assert!(!partial.contains(&mr_uid(1001).as_str().to_owned()));
    assert!(
        world
            .store
            .sync_cursor(world.source, &format!("gitlab:project:{PROJECT_ID}"))
            .unwrap()
            .is_none(),
        "the cursor did not move"
    );

    world.gitlab.set(
        &mr_path(1, "discussions"),
        ok(json!([thread(
            "d1",
            vec![
                note(3001, COLLEAGUE, "their question", &hours_ago(1)),
                note(3002, ME, "my answer", &hours_ago(1)),
            ]
        )])),
    );
    let report = world.sync();
    assert_eq!(report.status, SyncRunStatus::Ok);
    let mut fresh = World::new();
    standard(&mut fresh);
    fresh.sync();
    assert_eq!(
        world.uids(),
        fresh.uids(),
        "same items as an uninterrupted sync"
    );
    for uid in [mr_uid(1003), note_uid(3101)] {
        assert_eq!(
            world.store.evidence_history(&uid).unwrap().len(),
            1,
            "no duplicate revisions"
        );
    }
}

#[test]
fn a_dropped_connection_is_retried_and_a_certificate_error_is_not() {
    let mut world = World::new();
    world
        .gitlab
        .fail(&mrs_path(), HttpError::Connection("reset".to_owned()));
    world.gitlab.on(
        &mrs_path(),
        ok(json!([mr(1001, 1, ME, &hours_ago(1), &[])])),
    );
    quiet_mr(&world.gitlab, 1);
    assert_eq!(world.sync().status, SyncRunStatus::Ok);

    world
        .gitlab
        .set_fail("/user", HttpError::Certificate("unknown issuer".to_owned()));
    world.gitlab.clear_requests();
    let report = world.sync();
    assert_eq!(report.status, SyncRunStatus::Failed);
    assert_eq!(world.gitlab.requests.lock().unwrap().len(), 1, "no retry");
}

#[test]
fn a_deleted_comment_is_marked_not_seen_and_kept() {
    let mut world = World::new();
    standard(&mut world);
    world.sync();
    world.gitlab.set(
        &mr_path(1, "discussions"),
        ok(json!([thread(
            "d1",
            vec![note(3001, COLLEAGUE, "their question", &hours_ago(1))]
        )])),
    );
    // Make merge request 1 updated again so it is re-read.
    world.waiter.now.set(now() + chrono::Duration::hours(1));
    world.gitlab.set(
        &mrs_path(),
        ok(json!([mr(1001, 1, ME, &minutes_ago(-30), &[])])),
    );
    let report = world.sync();
    assert_eq!(report.projects[0].marked_not_seen, 1);
    let gone = world
        .store
        .current_evidence(&note_uid(3002))
        .unwrap()
        .unwrap();
    assert!(matches!(
        gone.state.upstream,
        UpstreamStatus::NotSeenSince { .. }
    ));
    let mr = world
        .store
        .current_evidence(&mr_uid(1001))
        .unwrap()
        .unwrap();
    assert_eq!(mr.state.upstream, UpstreamStatus::Present);
}

#[test]
fn incomplete_discussions_never_mark_anything_not_seen() {
    let mut world = World::new();
    standard(&mut world);
    world.sync();
    world.options.max_discussion_pages = 1;
    world.gitlab.set(
        &mr_path(1, "discussions"),
        page(
            json!([single("x", note(3001, COLLEAGUE, "q", &hours_ago(1)))]),
            Some(2),
        ),
    );
    world.waiter.now.set(now() + chrono::Duration::hours(1));
    world.gitlab.set(
        &mrs_path(),
        ok(json!([mr(1001, 1, ME, &minutes_ago(-30), &[])])),
    );
    let report = world.sync();
    assert_eq!(report.status, SyncRunStatus::Partial);
    assert_eq!(report.projects[0].marked_not_seen, 0);
    let mine = world
        .store
        .current_evidence(&note_uid(3002))
        .unwrap()
        .unwrap();
    assert_eq!(mine.state.upstream, UpstreamStatus::Present);
}

#[test]
fn a_merge_request_deleted_mid_sync_is_skipped_and_nothing_is_lost() {
    let mut world = World::new();
    standard(&mut world);
    world.sync();
    world.waiter.now.set(now() + chrono::Duration::hours(1));
    world.gitlab.set(
        &mrs_path(),
        ok(json!([
            mr(1001, 1, ME, &minutes_ago(-30), &[]),
            mr(1003, 3, COLLEAGUE, &minutes_ago(-20), &[]),
        ])),
    );
    world.gitlab.set(
        &mr_path(3, "discussions"),
        status(404, &[], json!({ "message": "404 Not found" })),
    );
    let before = world.uids();
    let report = world.sync();
    assert_eq!(report.status, SyncRunStatus::Ok, "{report:?}");
    assert_eq!(report.projects[0].items_skipped, 1);
    assert_eq!(world.uids(), before, "nothing deleted or marked");
    let approval = world
        .of_kind(EvidenceKind::Approval)
        .into_iter()
        .next()
        .unwrap();
    assert_eq!(approval.state.upstream, UpstreamStatus::Present);
}

#[test]
fn approvals_unavailable_on_an_edition_are_reported_not_guessed() {
    let mut world = World::new();
    world.gitlab.on(
        &mrs_path(),
        ok(json!([mr(1001, 1, COLLEAGUE, &hours_ago(1), &[ME])])),
    );
    world.gitlab.on(&mr_path(1, "discussions"), ok(json!([])));
    world.gitlab.on(&mr_path(1, "commits"), ok(json!([])));
    // No approvals route: 404.
    let report = world.sync();
    assert_eq!(report.status, SyncRunStatus::Ok);
    assert_eq!(report.projects[0].approvals_unavailable, 1);
    assert!(world.of_kind(EvidenceKind::Approval).is_empty());
    assert_eq!(world.uids(), vec![mr_uid(1001).as_str().to_owned()]);
}

/// An older version: `/version` only, no `draft`, no `reviewers`, no `approved_at`, no
/// `updated_at` on notes.
fn older_version(world: &World, notes: Vec<serde_json::Value>) {
    let g = &world.gitlab;
    g.set(
        "/metadata",
        status(404, &[], json!({ "message": "404 Not Found" })),
    );
    g.on(
        "/version",
        ok(json!({ "version": "13.12.15", "revision": "x" })),
    );
    let mut listed = mr(1001, 1, COLLEAGUE, &hours_ago(1), &[]);
    let fields = listed.as_object_mut().unwrap();
    fields.remove("draft");
    fields.remove("reviewers");
    fields.insert("work_in_progress".to_owned(), json!(true));
    g.on(&mrs_path(), ok(json!([listed])));
    let notes: Vec<_> = notes
        .into_iter()
        .map(|mut n| {
            n.as_object_mut().unwrap().remove("updated_at");
            single(&format!("s{}", n["id"]), n)
        })
        .collect();
    g.on(&mr_path(1, "discussions"), ok(json!(notes)));
    g.on(&mr_path(1, "approvals"), ok(approved_by(&[(ME, None)])));
    g.on(&mr_path(1, "commits"), ok(json!([])));
}

#[test]
fn an_older_version_without_approved_at_uses_confirmed_notes_only() {
    // Without system notes, the approval has no time and is not an item.
    let mut world = World::new();
    older_version(&world, vec![]);
    let report = world.sync();
    assert_eq!(report.status, SyncRunStatus::Ok, "{report:?}");
    assert_eq!(report.gitlab_version.as_deref(), Some("13.12.15"));
    assert!(!report.approval_history);
    assert_eq!(report.projects[0].approvals_without_time, 1);
    assert!(world.of_kind(EvidenceKind::Approval).is_empty());
    // The draft flag comes from the older field; no reviewers field is no request.
    let stored = world.store.current_evidence(&mr_uid(1001)).unwrap();
    assert!(
        stored.is_none(),
        "not mine, not requested, no activity of mine"
    );

    // With its notes: earlier approval, unapproval, and the current approval.
    let mut world = World::new();
    older_version(
        &world,
        vec![
            system(4001, ME, "approved this merge request", &hours_ago(5)),
            system(4002, ME, "unapproved this merge request", &hours_ago(4)),
            system(4003, ME, "approved this merge request", &hours_ago(2)),
            system(
                4004,
                COLLEAGUE,
                "unapproved this merge request",
                &hours_ago(2),
            ),
        ],
    );
    let report = world.sync();
    assert!(report.approval_history);
    let mut expected: Vec<String> = [
        EvidenceItem::gitlab_approval(&instance(), 1001, ME, GitLabApprovalKey::Note(4001)),
        EvidenceItem::gitlab_approval(&instance(), 1001, ME, GitLabApprovalKey::Note(4003)),
        EvidenceItem::gitlab_unapproval(&instance(), 1001, ME, 4002),
    ]
    .iter()
    .map(|i| i.uid().as_str().to_owned())
    .collect();
    expected.push(mr_uid(1001).as_str().to_owned());
    expected.sort();
    assert_eq!(world.uids(), expected, "never a colleague's unapproval");
    let stored = world
        .store
        .current_evidence(&mr_uid(1001))
        .unwrap()
        .unwrap();
    let EvidenceAttributes::ChangeRequest(attrs) = stored.revision.attributes() else {
        panic!("change request");
    };
    assert!(attrs.draft, "work_in_progress");
    assert!(attrs.requested_reviewers.is_empty());
    let unapproval = world
        .store
        .current_evidence(EvidenceItem::gitlab_unapproval(&instance(), 1001, ME, 4002).uid())
        .unwrap()
        .unwrap();
    assert_eq!(unapproval.revision.occurred_at(), at(&hours_ago(4)));
    // Again: nothing new.
    let again = world.sync();
    assert_eq!(again.projects[0].revisions_added, 0);
}

#[test]
fn approval_history_on_a_current_version_never_duplicates_an_approval() {
    let mut world = World::new();
    let g = &world.gitlab;
    g.on(
        &mrs_path(),
        ok(json!([mr(1001, 1, COLLEAGUE, &hours_ago(1), &[])])),
    );
    g.set(
        &mr_path(1, "discussions"),
        ok(json!([
            single(
                "a",
                system(4001, ME, "approved this merge request", &hours_ago(5))
            ),
            single(
                "b",
                system(4002, ME, "unapproved this merge request", &hours_ago(4))
            ),
            // GitLab writes the note a moment after approved_at.
            single(
                "c",
                system(4003, ME, "approved this merge request", &minutes_ago(119))
            ),
        ])),
    );
    g.set(
        &mr_path(1, "approvals"),
        ok(approved_by(&[(ME, Some(&hours_ago(2)))])),
    );
    g.on(&mr_path(1, "commits"), ok(json!([])));
    world.sync();
    let current = EvidenceItem::gitlab_approval(
        &instance(),
        1001,
        ME,
        GitLabApprovalKey::ApprovedAt(at(&hours_ago(2))),
    );
    let mut expected: Vec<String> = [
        current.clone(),
        EvidenceItem::gitlab_approval(&instance(), 1001, ME, GitLabApprovalKey::Note(4001)),
        EvidenceItem::gitlab_unapproval(&instance(), 1001, ME, 4002),
    ]
    .iter()
    .map(|i| i.uid().as_str().to_owned())
    .collect();
    expected.push(mr_uid(1001).as_str().to_owned());
    expected.sort();
    assert_eq!(world.uids(), expected);

    // Later I unapprove: the approval state no longer lists me, but the approval at
    // two hours ago is still the one recorded from approved_at.
    world.waiter.now.set(now() + chrono::Duration::hours(1));
    world.gitlab.set(
        &mrs_path(),
        ok(json!([mr(1001, 1, COLLEAGUE, &minutes_ago(-30), &[])])),
    );
    world.gitlab.set(
        &mr_path(1, "discussions"),
        ok(json!([
            single(
                "a",
                system(4001, ME, "approved this merge request", &hours_ago(5))
            ),
            single(
                "b",
                system(4002, ME, "unapproved this merge request", &hours_ago(4))
            ),
            single(
                "c",
                system(4003, ME, "approved this merge request", &minutes_ago(119))
            ),
            single(
                "d",
                system(4005, ME, "unapproved this merge request", &minutes_ago(-30))
            ),
        ])),
    );
    world
        .gitlab
        .set(&mr_path(1, "approvals"), ok(approved_by(&[])));
    world.sync();
    expected.push(
        EvidenceItem::gitlab_unapproval(&instance(), 1001, ME, 4005)
            .uid()
            .as_str()
            .to_owned(),
    );
    expected.sort();
    assert_eq!(
        world.uids(),
        expected,
        "no note-keyed copy of the current approval"
    );
    // The approval is kept (an approval is never marked not seen).
    let stored = world
        .store
        .current_evidence(current.uid())
        .unwrap()
        .unwrap();
    assert_eq!(stored.state.upstream, UpstreamStatus::Present);
}

#[test]
fn unconfirmed_note_wording_is_never_used() {
    let mut world = World::new();
    let g = &world.gitlab;
    g.on(
        &mrs_path(),
        ok(json!([mr(1001, 1, COLLEAGUE, &hours_ago(1), &[])])),
    );
    // An instance whose system notes read differently (localised or reworded).
    g.on(
        &mr_path(1, "discussions"),
        ok(json!([
            single(
                "a",
                system(
                    4001,
                    ME,
                    "hat diesen Merge Request genehmigt",
                    &hours_ago(5)
                )
            ),
            single(
                "b",
                system(4002, ME, "unapproved this merge request", &hours_ago(4))
            ),
            single(
                "c",
                system(
                    4003,
                    ME,
                    "hat diesen Merge Request genehmigt",
                    &hours_ago(2)
                )
            ),
        ])),
    );
    g.on(
        &mr_path(1, "approvals"),
        ok(approved_by(&[(ME, Some(&hours_ago(2)))])),
    );
    g.on(&mr_path(1, "commits"), ok(json!([])));
    let report = world.sync();
    assert!(!report.approval_history);
    assert_eq!(
        world.of_kind(EvidenceKind::Approval).len(),
        1,
        "only the current approval"
    );
    let approval = &world.of_kind(EvidenceKind::Approval)[0];
    let EvidenceAttributes::Approval(a) = approval.revision.attributes() else {
        panic!("approval");
    };
    assert_eq!(a.source, ApprovalSource::CurrentState);
}

#[test]
fn bodies_are_kept_only_for_my_items_and_only_when_switched_on() {
    let mut world = World::new();
    world
        .store
        .set_retention_settings(RetentionSettings {
            store_own_bodies: true,
            max_age_days: None,
        })
        .unwrap();
    standard(&mut world);
    world.sync();
    let body = |uid: &worklog_evidence::EvidenceUid| {
        let stored = world.store.current_evidence(uid).unwrap().unwrap();
        match stored.revision.attributes() {
            EvidenceAttributes::ChangeRequest(a) => a.body.clone(),
            EvidenceAttributes::ReviewComment(a) => a.body.clone(),
            _ => None,
        }
        .map(|b| b.as_str().to_owned())
    };
    assert_eq!(
        body(&mr_uid(1001)).as_deref(),
        Some("Description written by the author.")
    );
    assert_eq!(body(&mr_uid(1002)), None, "not mine");
    assert_eq!(body(&note_uid(3002)).as_deref(), Some("my answer"));
    assert!(
        world
            .store
            .current_evidence(&note_uid(3001))
            .unwrap()
            .is_none()
    );
}

#[test]
fn removing_a_connection_keeps_evidence_another_connection_observes() {
    let mut world = World::new();
    standard(&mut world);
    let second = add_connection(&mut world.store, &mut world.credentials, &instance(), "-2");
    world
        .store
        .add_source_repository(second, &key(PROJECT), now())
        .unwrap();
    world.sync();
    let before: Vec<_> = world.evidence().into_iter().map(|e| e.revision).collect();
    let stored = world.uids();
    let report = world.sync_source(second, &instance());
    assert_eq!(report.projects[0].revisions_added, 0, "shared revisions");
    let after: Vec<_> = world.evidence().into_iter().map(|e| e.revision).collect();
    assert_eq!(after, before);
    assert_eq!(
        world
            .store
            .evidence_observations(&mr_uid(1001))
            .unwrap()
            .len(),
        2
    );

    world
        .store
        .remove_evidence_source(world.source, &mut world.credentials)
        .unwrap();
    assert_eq!(world.uids(), stored, "still observed by the second");
    let observations = world.store.evidence_observations(&mr_uid(1001)).unwrap();
    assert_eq!(observations.len(), 1);
    assert_eq!(observations[0].source, second);
    assert!(
        world
            .store
            .connection_secret(&world.credentials, second)
            .unwrap()
            .is_some()
    );
    world
        .store
        .remove_evidence_source(second, &mut world.credentials)
        .unwrap();
    assert!(world.evidence().is_empty(), "nobody observes it any more");
}

#[test]
fn two_instances_keep_separate_identities_and_requests() {
    const OTHER: &str = "https://gitlab.other.example";
    let other = GitLabInstance::from_base_url(OTHER).unwrap();
    let mut world = World::new();
    world.gitlab.on(
        &mrs_path(),
        ok(json!([mr(1001, 1, ME, &hours_ago(1), &[])])),
    );
    quiet_mr(&world.gitlab, 1);
    let second = add_connection(&mut world.store, &mut world.credentials, &other, "");
    let other_key = RemoteRepositoryKey::from_remote_url(&format!("{OTHER}/acme/app")).unwrap();
    world
        .store
        .add_source_repository(second, &other_key, now())
        .unwrap();
    serve_instance(&world.gitlab, OTHER);
    let r = root(OTHER);
    world.gitlab.on(
        &format!("{r}/projects/acme%2Fapp"),
        ok(project_json(OTHER, 777, "acme/app")),
    );
    // The same merge request id on another instance is another merge request.
    world.gitlab.on(
        &format!("{r}{}", mrs_path_for(777)),
        ok(json!([mr_at(
            OTHER,
            777,
            "acme/app",
            1001,
            1,
            ME,
            &hours_ago(1),
            &[]
        )])),
    );
    for what in ["discussions?per_page=100", "commits?per_page=100"] {
        world.gitlab.on(
            &format!("{r}/projects/777/merge_requests/1/{what}"),
            ok(json!([])),
        );
    }
    world.gitlab.on(
        &format!("{r}/projects/777/merge_requests/1/approvals"),
        ok(approved_by(&[])),
    );
    assert_eq!(world.sync().status, SyncRunStatus::Ok);
    let report = world.sync_source(second, &other);
    assert_eq!(report.status, SyncRunStatus::Ok, "{report:?}");
    let theirs = EvidenceItem::gitlab_merge_request(&other, 1001)
        .uid()
        .clone();
    assert_ne!(theirs, mr_uid(1001));
    assert_eq!(
        mr_uid(1001).as_str(),
        "gitlab:scm.example.com:8443:merge_request:1001"
    );
    assert_eq!(
        theirs.as_str(),
        "gitlab:gitlab.other.example:merge_request:1001"
    );
    let uids = world.uids();
    assert!(uids.contains(&theirs.as_str().to_owned()));
    assert!(uids.contains(&mr_uid(1001).as_str().to_owned()));
    let stored = world.store.current_evidence(&theirs).unwrap().unwrap();
    assert_eq!(
        stored.revision.repository(),
        Some(&RepositoryRef::Remote(other_key))
    );
    // A connection never syncs with another instance's client.
    let mismatch = {
        let token = world
            .store
            .connection_secret(&world.credentials, second)
            .unwrap()
            .unwrap();
        let api = worklog_gitlab::GitLabApi::new(
            &world.gitlab,
            &instance(),
            &token,
            &world.waiter,
            worklog_gitlab::WaitPolicy::default(),
        );
        worklog_gitlab::sync_gitlab(&mut world.store, &api, second, world.options)
    };
    assert!(mismatch.is_err());
    // Ports matter: the same host on 443 is a different instance.
    let plain = GitLabInstance::from_base_url("https://scm.example.com/gitlab").unwrap();
    assert_ne!(
        EvidenceItem::gitlab_merge_request(&plain, 1001).uid(),
        &mr_uid(1001)
    );
}

#[test]
fn a_project_address_on_another_instance_is_refused() {
    let mut world = World::new();
    world.gitlab.set(
        &format!("/projects/{}", PROJECT.replace('/', "%2F")),
        ok(project_json(
            "https://scm.example.com:9443/gitlab",
            PROJECT_ID,
            PROJECT,
        )),
    );
    let report = world.sync();
    assert_eq!(report.status, SyncRunStatus::Failed);
    assert_eq!(
        report.projects[0].error_code.as_deref(),
        Some("malformed_response")
    );
    assert_eq!(world.gitlab.count(&mrs_path()), 0);
}

#[test]
fn projects_resolve_through_the_target_project_and_forks_are_recorded() {
    let mut world = World::new();
    let mut forked = mr(1001, 1, ME, &hours_ago(1), &[]);
    forked["source_project_id"] = json!(888);
    world.gitlab.on(&mrs_path(), ok(json!([forked])));
    quiet_mr(&world.gitlab, 1);
    world
        .gitlab
        .on("/projects/888", ok(project_json(BASE, 888, "me/app-fork")));
    world.sync();
    let stored = world
        .store
        .current_evidence(&mr_uid(1001))
        .unwrap()
        .unwrap();
    let EvidenceAttributes::ChangeRequest(attrs) = stored.revision.attributes() else {
        panic!("change request");
    };
    assert_eq!(attrs.source_repository, Some(key("me/app-fork")));
    assert!(matches!(
        world.store.resolve_project(&mr_uid(1001)).unwrap(),
        Some(ProjectResolution::Unresolved)
    ));
    let project = world.store.create_project("Acme", now()).unwrap();
    world
        .store
        .link_project_repository(project, &RepositoryRef::Remote(key(PROJECT)), now())
        .unwrap();
    let Some(ProjectResolution::Resolved(association)) =
        world.store.resolve_project(&mr_uid(1001)).unwrap()
    else {
        panic!("resolves through the target project");
    };
    assert_eq!(association.project, project);
    // The project is recorded as hosted on this instance.
    let repository = world
        .store
        .remote_repository(&key(PROJECT))
        .unwrap()
        .unwrap();
    assert!(format!("{repository:?}").contains("scm.example.com:8443"));
}

use worklog_evidence::RemoteRepositoryKey;
