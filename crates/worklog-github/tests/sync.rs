//! GitHub sync against a scripted API (no network): what is collected, deduplication,
//! pagination, rate limits, permission failures, interruption, removal, provenance,
//! privacy and malformed responses.
#![expect(clippy::unwrap_used, reason = "tests fail loudly")]

mod common;

use common::*;
use serde_json::json;
use worklog_evidence::{
    Actor, Authorship, ChangeRequestState, EvidenceAttributes, EvidenceItem, EvidenceKind,
    ProjectResolution, RepositoryRef, RetentionSettings, ReviewRequestAction, SyncRunStatus,
    UpstreamStatus,
};
use worklog_http::HttpError;

const MY_COMMIT: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const THEIR_COMMIT: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn request_event(id: u64, actor: u64, reviewer: u64, created: &str) -> serde_json::Value {
    json!({ "event": "review_requested", "id": id, "actor": user(actor),
            "requested_reviewer": user(reviewer), "created_at": created })
}

/// Four pull requests updated in the last hours and one older than the window:
/// - #1 by me: a colleague's approval, my conversation comment, my request to the
///   colleague, one commit of mine and one of theirs;
/// - #2 by the colleague: I was asked, I submitted a review (and have a pending one),
///   I commented on the diff; the colleague commented too;
/// - #3 by the colleague: someone else was asked, nothing of mine;
/// - #4 by the colleague: I was asked and have not reviewed yet;
/// - #5: updated 40 days ago, outside the first sync's window.
fn standard(world: &World) {
    let g = &world.github;
    g.on(
        &pulls_path(),
        ok(json!([
            pr(1004, 4, COLLEAGUE, &hours_ago(2)),
            pr(1003, 3, COLLEAGUE, &hours_ago(3)),
            pr(1002, 2, COLLEAGUE, &hours_ago(4)),
            pr(1001, 1, ME, &hours_ago(5)),
            pr(1005, 5, COLLEAGUE, &days_ago(40)),
        ])),
    );
    // #1
    g.on(
        &pr_path(1, "reviews"),
        ok(
            json!([{ "id": 4100, "user": user(COLLEAGUE), "state": "APPROVED",
                    "submitted_at": hours_ago(6), "body": "LGTM from colleague" }]),
        ),
    );
    g.on(&pr_path(1, "comments_diff"), ok(json!([])));
    g.on(
        &pr_path(1, "comments"),
        ok(
            json!([{ "id": 3001, "user": user(ME), "created_at": hours_ago(7),
                    "updated_at": hours_ago(7), "body": "my reply",
                    "html_url": format!("https://github.com/{REPO}/pull/1#issuecomment-3001") }]),
        ),
    );
    g.on(
        &pr_path(1, "timeline"),
        ok(json!([
            { "event": "committed", "sha": MY_COMMIT },
            request_event(5001, ME, COLLEAGUE, &hours_ago(8)),
        ])),
    );
    g.on(
        &pr_path(1, "commits"),
        ok(json!([
            { "sha": MY_COMMIT, "commit": { "author": { "email": "7+me@users.noreply.github.com" } } },
            { "sha": THEIR_COMMIT, "commit": { "author": { "email": COLLEAGUE_EMAIL } } },
        ])),
    );
    // #2
    g.on(
        &pr_path(2, "reviews"),
        ok(json!([
            { "id": 4001, "user": user(ME), "state": "COMMENTED",
              "submitted_at": hours_ago(5), "body": "my review" },
            { "id": 4002, "user": user(ME), "state": "PENDING", "body": "draft" },
        ])),
    );
    g.on(
        &pr_path(2, "comments_diff"),
        ok(json!([
            { "id": 3101, "pull_request_review_id": 4001, "user": user(ME),
              "path": "src/lib.rs", "line": 3, "created_at": hours_ago(5),
              "updated_at": hours_ago(5), "body": "my diff remark",
              "diff_hunk": "@@ -1,3 +1,3 @@ SECRET_SOURCE_LINE" },
            { "id": 3102, "user": user(COLLEAGUE), "path": "src/lib.rs", "line": 4,
              "created_at": hours_ago(5), "updated_at": hours_ago(5),
              "body": "their words", "diff_hunk": "@@ SECRET_SOURCE_LINE" },
        ])),
    );
    g.on(
        &pr_path(2, "comments"),
        ok(
            json!([{ "id": 3201, "user": user(COLLEAGUE), "created_at": hours_ago(5),
                    "updated_at": hours_ago(5), "body": "their conversation" }]),
        ),
    );
    g.on(
        &pr_path(2, "timeline"),
        ok(json!([request_event(5002, COLLEAGUE, ME, &hours_ago(30))])),
    );
    g.on(
        &pr_path(2, "commits"),
        ok(json!([{ "sha": THEIR_COMMIT, "commit": { "author": { "email": COLLEAGUE_EMAIL } } }])),
    );
    // #3
    quiet_pr(g, 3);
    g.set(
        &pr_path(3, "timeline"),
        ok(json!([request_event(5003, COLLEAGUE, 123, &hours_ago(3))])),
    );
    // #4
    quiet_pr(g, 4);
    g.set(
        &pr_path(4, "timeline"),
        ok(json!([request_event(5004, COLLEAGUE, ME, &hours_ago(2))])),
    );
}

fn uids(items: &[worklog_storage::StoredEvidence]) -> Vec<String> {
    let mut uids: Vec<String> = items
        .iter()
        .map(|e| e.revision.item().uid().as_str().to_owned())
        .collect();
    uids.sort();
    uids
}

#[test]
fn first_sync_keeps_my_work_and_never_turns_a_request_into_a_review() {
    let mut world = World::new();
    standard(&world);
    let report = world.sync();
    assert_eq!(report.status, SyncRunStatus::Ok, "{report:?}");
    let repo = &report.repositories[0];
    assert_eq!(repo.status, SyncRunStatus::Ok);
    assert_eq!(repo.pull_requests_seen, 4, "#5 is older than 30 days");
    assert_eq!(repo.pull_requests_kept, 3, "#3 has nothing of mine");

    assert_eq!(
        uids(&world.of_kind(EvidenceKind::PullRequest)),
        [
            "github:pull_request:1001",
            "github:pull_request:1002",
            "github:pull_request:1004"
        ]
    );
    // Only my submitted review: not the colleague's approval, not my pending draft.
    assert_eq!(
        uids(&world.of_kind(EvidenceKind::Review)),
        ["github:review:4001"]
    );
    // Requests that ask me or that I made; never the one between other people.
    let requests = world.of_kind(EvidenceKind::ReviewRequest);
    assert_eq!(
        uids(&requests),
        [
            "github:review_request:5001",
            "github:review_request:5002",
            "github:review_request:5004"
        ]
    );
    for request in &requests {
        let EvidenceAttributes::ReviewRequest(attrs) = request.revision.attributes() else {
            panic!("review request attributes");
        };
        assert_eq!(attrs.action, ReviewRequestAction::Requested);
    }
    // #4: asked, not reviewed: a request and no review.
    let pr4 = EvidenceItem::github_pull_request(1004).uid().clone();
    assert!(world.evidence().iter().all(|e| {
        e.revision.item().kind() != EvidenceKind::Review
            || e.revision.attributes().change_request() != Some(&pr4)
    }));
    // My comments only: conversation and diff, distinct uids.
    assert_eq!(
        uids(&world.of_kind(EvidenceKind::ReviewComment)),
        ["github:issue_comment:3001", "github:review_comment:3101"]
    );

    // #1: authorship of the pull request and its commits.
    let pr1 = world
        .store
        .current_evidence(EvidenceItem::github_pull_request(1001).uid())
        .unwrap()
        .unwrap();
    assert!(pr1.revision.actor().is_me());
    let EvidenceAttributes::ChangeRequest(attrs) = pr1.revision.attributes() else {
        panic!("change request");
    };
    assert_eq!(attrs.state, ChangeRequestState::Open);
    assert_eq!(attrs.commits.len(), 2);
    assert_eq!(attrs.commits[0].authorship, Authorship::SelfAuthored);
    assert_eq!(attrs.commits[1].authorship, Authorship::OtherAuthored);
    assert_eq!(attrs.body, None, "bodies are off by default");
    assert_eq!(
        pr1.revision.repository(),
        Some(&RepositoryRef::Remote(key(REPO))),
        "target repository"
    );
    // #2 is someone else's, recorded by login and id only.
    let pr2 = world
        .store
        .current_evidence(EvidenceItem::github_pull_request(1002).uid())
        .unwrap()
        .unwrap();
    let Actor::Other(person) = pr2.revision.actor() else {
        panic!("someone else");
    };
    assert_eq!(
        (person.login(), person.user_id()),
        (Some("colleague"), Some(COLLEAGUE))
    );

    // Only metadata endpoints; commits only for kept pull requests; the right token.
    let requests = world.github.requests.lock().unwrap().clone();
    assert!(requests.iter().all(|r| !r.contains("/files")
        && !r.contains(".diff")
        && !r.contains(".patch")
        && !r.contains("/contents")));
    assert_eq!(world.github.count(&pr_path(3, "commits")), 0);
    assert_eq!(world.github.count("/repos/acme/app/pulls/5"), 0);
    assert!(!*world.github.bad_token.lock().unwrap());
    assert!(world.github.unknown.lock().unwrap().is_empty());
}

#[test]
fn repeated_syncs_add_nothing_and_read_only_what_changed() {
    let mut world = World::new();
    standard(&world);
    let first = world.sync();
    let stored = world.evidence().len();
    assert_eq!(first.repositories[0].revisions_added as usize, stored);

    world.github.clear_requests();
    let second = world.sync();
    assert_eq!(second.status, SyncRunStatus::Ok);
    assert_eq!(second.repositories[0].revisions_added, 0);
    assert_eq!(world.evidence().len(), stored, "no duplicates");
    // The cursor narrows the window to the newest pull request (ten minutes overlap).
    assert_eq!(second.repositories[0].pull_requests_seen, 1);
    assert_eq!(world.github.count(&pr_path(1, "reviews")), 0);

    // A changed title adds one revision to that pull request only.
    let mut renamed = pr(1004, 4, COLLEAGUE, &hours_ago(0));
    renamed["title"] = json!("Renamed");
    world.github.set(&pulls_path(), ok(json!([renamed])));
    let third = world.sync();
    assert_eq!(third.repositories[0].revisions_added, 1);
    let history = world
        .store
        .evidence_history(EvidenceItem::github_pull_request(1004).uid())
        .unwrap();
    assert_eq!(history.len(), 2);
    assert_eq!(world.evidence().len(), stored);
}

#[test]
fn pagination_follows_link_headers_on_every_listing() {
    let mut world = World::new();
    let first = format!("/repos/{REPO}/pulls?state=all&sort=updated&direction=desc&per_page=100");
    let second =
        "/repositories/555/pulls?state=all&sort=updated&direction=desc&per_page=100&page=2";
    world.github.on(
        &first,
        page(json!([pr(1002, 2, COLLEAGUE, &hours_ago(1))]), Some(second)),
    );
    world.github.on(
        second,
        page(
            json!([
                pr(1001, 1, ME, &hours_ago(2)),
                pr(1000, 0, ME, &days_ago(45))
            ]),
            Some("/repositories/555/pulls?page=3"),
        ),
    );
    quiet_pr(&world.github, 1);
    quiet_pr(&world.github, 2);
    let reviews_2 = "/repositories/555/pulls/2/reviews?per_page=100&page=2";
    world.github.set(
        &pr_path(2, "reviews"),
        page(
            json!([{ "id": 1, "user": user(COLLEAGUE), "state": "COMMENTED",
                      "submitted_at": hours_ago(3) }]),
            Some(reviews_2),
        ),
    );
    world.github.on(
        reviews_2,
        page(
            json!([{ "id": 2, "user": user(ME), "state": "APPROVED",
                      "submitted_at": hours_ago(2) }]),
            None,
        ),
    );
    let report = world.sync();
    assert_eq!(report.status, SyncRunStatus::Ok, "{report:?}");
    // Page 3 is never requested: page 2 already reached the window's start.
    assert_eq!(world.github.count("/repositories/555/pulls?page=3"), 0);
    assert_eq!(
        uids(&world.of_kind(EvidenceKind::Review)),
        ["github:review:2"]
    );
    assert_eq!(
        uids(&world.of_kind(EvidenceKind::PullRequest)),
        ["github:pull_request:1001", "github:pull_request:1002"]
    );
}

#[test]
fn rate_limits_are_waited_out_within_the_budget() {
    let mut world = World::new();
    let reset = (now() + chrono::Duration::seconds(30))
        .timestamp()
        .to_string();
    world.github.set(
        "/user",
        status(
            403,
            &[
                ("x-ratelimit-remaining", "0"),
                ("x-ratelimit-reset", &reset),
            ],
            "API rate limit exceeded",
        ),
    );
    world.github.on("/user", ok(user(ME)));
    world.github.on(
        &pulls_path(),
        status(429, &[("retry-after", "5")], "slow down"),
    );
    world.github.on(&pulls_path(), ok(json!([])));
    let report = world.sync();
    assert_eq!(report.status, SyncRunStatus::Ok, "{report:?}");
    let waits: Vec<u64> = world
        .waiter
        .waits
        .borrow()
        .iter()
        .map(|d| d.as_secs())
        .collect();
    assert_eq!(waits, [31, 5]);
}

#[test]
fn a_long_rate_limit_stops_the_sync_and_moves_no_cursor() {
    let mut world = World::new();
    standard(&world);
    let reset = (now() + chrono::Duration::hours(1)).timestamp().to_string();
    world.github.set(
        &pulls_path(),
        status(
            403,
            &[
                ("x-ratelimit-remaining", "0"),
                ("x-ratelimit-reset", &reset),
            ],
            "API rate limit exceeded",
        ),
    );
    let report = world.sync();
    assert_eq!(report.status, SyncRunStatus::Failed);
    assert_eq!(report.error_code.as_deref(), Some("rate_limited"));
    assert!(report.error_detail.unwrap().contains("13:00 UTC"));
    assert!(
        world.waiter.waits.borrow().is_empty(),
        "an hour is not waited"
    );
    assert!(world.evidence().is_empty());
    assert_eq!(
        world
            .store
            .sync_cursor(world.source, "github:repo:555")
            .unwrap(),
        None
    );
}

#[test]
fn a_missing_permission_is_named_and_other_repositories_continue() {
    let mut world = World::new();
    let other = "acme/tools";
    world
        .store
        .add_source_repository(world.source, &key(other), now())
        .unwrap();
    world.github.on(
        &pulls_path(),
        status(
            403,
            &[("x-accepted-github-permissions", "pull_requests=read")],
            "Resource not accessible by personal access token",
        ),
    );
    world.github.on(
        &format!("/repos/{other}"),
        ok(json!({ "id": 556, "full_name": other, "html_url": format!("https://github.com/{other}") })),
    );
    world.github.on(
        &format!("/repos/{other}/pulls?state=all&sort=updated&direction=desc&per_page=100"),
        ok(json!([])),
    );
    let report = world.sync();
    assert_eq!(report.status, SyncRunStatus::Partial);
    let app = report
        .repositories
        .iter()
        .find(|r| r.key == key(REPO))
        .unwrap();
    assert_eq!(app.status, SyncRunStatus::Failed);
    assert_eq!(app.error_code.as_deref(), Some("missing_permission"));
    assert!(
        app.error_detail
            .as_ref()
            .unwrap()
            .contains("Pull requests: Read")
    );
    let tools = report
        .repositories
        .iter()
        .find(|r| r.key == key(other))
        .unwrap();
    assert_eq!(tools.status, SyncRunStatus::Ok);
    // The status is kept for the UI.
    let stored = world.store.source_repositories(world.source).unwrap();
    let app = stored.iter().find(|r| r.key == key(REPO)).unwrap();
    assert_eq!(
        app.status.as_ref().unwrap().error_code.as_deref(),
        Some("missing_permission")
    );
}

#[test]
fn a_rejected_token_or_another_account_stops_every_repository() {
    let mut world = World::new();
    world
        .github
        .set("/user", status(401, &[], "Bad credentials"));
    let report = world.sync();
    assert_eq!(report.status, SyncRunStatus::Failed);
    assert_eq!(report.error_code.as_deref(), Some("unauthorized"));
    assert_eq!(
        report.repositories[0].error_code.as_deref(),
        Some("unauthorized")
    );
    assert_eq!(world.github.count("/repos/"), 0);

    world.github.set("/user", ok(user(COLLEAGUE)));
    let report = world.sync();
    assert_eq!(report.error_code.as_deref(), Some("account_mismatch"));
    assert_eq!(world.github.count("/repos/"), 0);
}

#[test]
fn an_inaccessible_repository_keeps_what_was_collected() {
    let mut world = World::new();
    standard(&world);
    world.sync();
    let before = world.evidence();
    world
        .github
        .set(&format!("/repos/{REPO}"), status(404, &[], "Not Found"));
    let report = world.sync();
    assert_eq!(
        report.repositories[0].error_code.as_deref(),
        Some("not_found")
    );
    assert!(
        report.repositories[0]
            .error_detail
            .as_ref()
            .unwrap()
            .contains("repository access")
    );
    let after = world.evidence();
    assert_eq!(after, before, "nothing removed or marked not seen");
}

#[test]
fn an_interrupted_sync_resumes_without_duplicates() {
    let mut world = World::new();
    standard(&world);
    // #2's timeline keeps failing: retried three times, then the repository stops.
    world
        .github
        .set(&pr_path(2, "timeline"), status(502, &[], "Bad Gateway"));
    let report = world.sync();
    let repo = &report.repositories[0];
    assert_eq!(repo.status, SyncRunStatus::Partial, "{repo:?}");
    assert_eq!(repo.error_code.as_deref(), Some("server_error"));
    assert_eq!(
        world.github.count(&pr_path(2, "timeline")),
        4,
        "1 try + 3 retries"
    );
    assert_eq!(
        world
            .store
            .sync_cursor(world.source, "github:repo:555")
            .unwrap(),
        None
    );
    let partial = world.evidence().len();
    assert!(partial > 0, "#1 was stored before the failure");

    world.github.set(
        &pr_path(2, "timeline"),
        ok(json!([request_event(5002, COLLEAGUE, ME, &hours_ago(30))])),
    );
    let report = world.sync();
    assert_eq!(report.status, SyncRunStatus::Ok);
    let mut fresh = World::new();
    standard(&fresh);
    fresh.sync();
    assert_eq!(
        uids(&world.evidence()),
        uids(&fresh.evidence()),
        "same as an uninterrupted sync"
    );
    assert!(
        world
            .store
            .sync_cursor(world.source, "github:repo:555")
            .unwrap()
            .is_some()
    );
}

#[test]
fn a_dropped_connection_is_retried_and_a_certificate_error_is_not() {
    let mut world = World::new();
    world
        .github
        .fail(&pulls_path(), HttpError::Connection("reset".to_owned()));
    world.github.on(&pulls_path(), ok(json!([])));
    assert_eq!(world.sync().status, SyncRunStatus::Ok);

    let mut world = World::new();
    world.github.set("/user", ok(user(ME)));
    world.github.set_fail(
        &format!("/repos/{REPO}"),
        HttpError::Certificate("unknown issuer".to_owned()),
    );
    let report = world.sync();
    assert_eq!(report.status, SyncRunStatus::Failed);
    assert_eq!(report.error_code.as_deref(), Some("certificate"));
    assert_eq!(world.github.count(&format!("/repos/{REPO}")), 1);
}

#[test]
fn a_deleted_comment_is_marked_not_seen_and_kept() {
    let mut world = World::new();
    standard(&world);
    world.sync();
    let comment = EvidenceItem::github_issue_comment(3001).uid().clone();
    // #1 is updated again and its conversation no longer has my comment.
    world
        .github
        .set(&pulls_path(), ok(json!([pr(1001, 1, ME, &hours_ago(0))])));
    world.github.set(&pr_path(1, "comments"), ok(json!([])));
    let report = world.sync();
    assert_eq!(report.repositories[0].marked_not_seen, 1);
    let stored = world.store.current_evidence(&comment).unwrap().unwrap();
    assert!(matches!(
        stored.state.upstream,
        UpstreamStatus::NotSeenSince { .. }
    ));
    // Other items of #1 are still present.
    let request = EvidenceItem::github_review_request(5001).uid().clone();
    let request = world.store.current_evidence(&request).unwrap().unwrap();
    assert_eq!(request.state.upstream, UpstreamStatus::Present);
}

#[test]
fn incomplete_listings_never_mark_anything_not_seen() {
    let mut world = World::new();
    standard(&world);
    world.sync();
    world
        .github
        .set(&pulls_path(), ok(json!([pr(1001, 1, ME, &hours_ago(0))])));
    // The conversation now has more pages than one sync reads.
    let next = "/repositories/555/issues/1/comments?per_page=100&page=2";
    world
        .github
        .set(&pr_path(1, "comments"), page(json!([]), Some(next)));
    world.github.set(next, page(json!([]), Some(next)));
    let report = world.sync();
    assert_eq!(report.repositories[0].status, SyncRunStatus::Partial);
    assert_eq!(report.repositories[0].marked_not_seen, 0);
    let comment = EvidenceItem::github_issue_comment(3001).uid().clone();
    let stored = world.store.current_evidence(&comment).unwrap().unwrap();
    assert_eq!(stored.state.upstream, UpstreamStatus::Present);
}

#[test]
fn malformed_responses_fail_the_repository_safely() {
    let mut world = World::new();
    world.github.on(
        &pulls_path(),
        worklog_http::HttpResponse::new(200, Vec::new(), "{not json".to_owned()),
    );
    let report = world.sync();
    assert_eq!(report.repositories[0].status, SyncRunStatus::Failed);
    assert_eq!(
        report.repositories[0].error_code.as_deref(),
        Some("malformed_response")
    );
    assert!(world.evidence().is_empty());
    assert_eq!(
        world
            .store
            .sync_cursor(world.source, "github:repo:555")
            .unwrap(),
        None
    );

    // A pull request whose fields break the model is left out; the rest is kept.
    let mut world = World::new();
    let mut broken = pr(1001, 1, ME, &hours_ago(1));
    broken["base"]["repo"] = json!(null);
    world.github.on(
        &pulls_path(),
        ok(json!([broken, pr(1002, 2, ME, &hours_ago(2))])),
    );
    quiet_pr(&world.github, 1);
    quiet_pr(&world.github, 2);
    let report = world.sync();
    assert_eq!(report.repositories[0].items_skipped, 1);
    assert_eq!(
        uids(&world.of_kind(EvidenceKind::PullRequest)),
        ["github:pull_request:1002"]
    );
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
    standard(&world);
    world.sync();
    let body = |uid: &worklog_evidence::EvidenceUid| {
        let stored = world.store.current_evidence(uid).unwrap().unwrap();
        match stored.revision.attributes() {
            EvidenceAttributes::ChangeRequest(a) => a.body.clone(),
            EvidenceAttributes::Review(a) => a.body.clone(),
            EvidenceAttributes::ReviewComment(a) => a.body.clone(),
            _ => None,
        }
        .map(|b| b.as_str().to_owned())
    };
    assert_eq!(
        body(EvidenceItem::github_pull_request(1001).uid()).as_deref(),
        Some("Description written by the author.")
    );
    assert_eq!(
        body(EvidenceItem::github_pull_request(1002).uid()),
        None,
        "not mine"
    );
    assert_eq!(
        body(EvidenceItem::github_review(4001).uid()).as_deref(),
        Some("my review")
    );
    assert_eq!(
        body(EvidenceItem::github_review_comment(3101).uid()).as_deref(),
        Some("my diff remark")
    );
}

#[test]
fn removing_a_connection_keeps_evidence_another_connection_observes() {
    let mut world = World::new();
    standard(&world);
    let second = add_connection(&mut world.store, &mut world.credentials, "github.com-2");
    world
        .store
        .add_source_repository(second, &key(REPO), now())
        .unwrap();
    world.sync();
    let revisions =
        |world: &World| -> Vec<_> { world.evidence().into_iter().map(|e| e.revision).collect() };
    let stored = world.evidence();
    let before = revisions(&world);
    let report = world.sync_source(second);
    assert_eq!(
        report.repositories[0].revisions_added, 0,
        "shared revisions"
    );
    assert_eq!(revisions(&world), before, "no new items or revisions");
    let pr1 = EvidenceItem::github_pull_request(1001).uid().clone();
    assert_eq!(world.store.evidence_observations(&pr1).unwrap().len(), 2);

    world
        .store
        .remove_evidence_source(world.source, &mut world.credentials)
        .unwrap();
    assert_eq!(
        uids(&world.evidence()),
        uids(&stored),
        "still observed by the second"
    );
    let observations = world.store.evidence_observations(&pr1).unwrap();
    assert_eq!(observations.len(), 1);
    assert_eq!(observations[0].source, second);
    // Its token is gone; the other's is not.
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
fn github_evidence_never_removes_or_changes_local_git_commits() {
    let mut world = World::new();
    standard(&world);
    world.sync();
    // The pull request lists commits by hash only; no commit item is created.
    assert!(world.of_kind(EvidenceKind::Commit).is_empty());
}

#[test]
fn projects_resolve_through_the_target_repository() {
    let mut world = World::new();
    standard(&world);
    world.sync();
    let pr1 = EvidenceItem::github_pull_request(1001).uid().clone();
    assert!(matches!(
        world.store.resolve_project(&pr1).unwrap(),
        Some(ProjectResolution::Unresolved)
    ));
    let project = world.store.create_project("Acme", now()).unwrap();
    world
        .store
        .link_project_repository(project, &RepositoryRef::Remote(key(REPO)), now())
        .unwrap();
    for uid in [
        pr1,
        EvidenceItem::github_review(4001).uid().clone(),
        EvidenceItem::github_review_request(5004).uid().clone(),
    ] {
        let Some(ProjectResolution::Resolved(association)) =
            world.store.resolve_project(&uid).unwrap()
        else {
            panic!("{uid} resolves");
        };
        assert_eq!(association.project, project);
    }
}

#[test]
fn a_renamed_repository_is_followed_and_tied_to_its_old_name() {
    let mut world = World::new();
    world.github.set(
        &format!("/repos/{REPO}"),
        ok(json!({ "id": 555, "full_name": "acme/app-renamed",
                   "html_url": "https://github.com/acme/app-renamed",
                   "parent": { "id": 1, "full_name": "upstream/app",
                               "html_url": "https://github.com/upstream/app" } })),
    );
    let renamed =
        "/repos/acme/app-renamed/pulls?state=all&sort=updated&direction=desc&per_page=100";
    let mut moved = pr(1001, 1, ME, &hours_ago(1));
    for side in ["head", "base"] {
        moved[side]["repo"]["html_url"] = json!("https://github.com/acme/app-renamed");
    }
    world.github.on(renamed, ok(json!([moved])));
    for what in ["reviews", "comments", "timeline", "commits"] {
        let kind = if what == "timeline" {
            "issues"
        } else {
            "pulls"
        };
        world.github.on(
            &format!("/repos/acme/app-renamed/{kind}/1/{what}?per_page=100"),
            ok(json!([])),
        );
    }
    world.github.on(
        "/repos/acme/app-renamed/issues/1/comments?per_page=100",
        ok(json!([])),
    );
    let report = world.sync();
    assert_eq!(report.status, SyncRunStatus::Ok, "{report:?}");
    let pr = world.of_kind(EvidenceKind::PullRequest);
    assert_eq!(
        pr[0].revision.repository(),
        Some(&RepositoryRef::Remote(key("acme/app-renamed")))
    );
    let old = world.store.remote_repository(&key(REPO)).unwrap().unwrap();
    let new = world
        .store
        .remote_repository(&key("acme/app-renamed"))
        .unwrap()
        .unwrap();
    assert_eq!(
        old.repository.relation_to(&new.repository),
        worklog_evidence::RepositoryRelation::Same
    );
    assert_eq!(new.repository.fork_parent(), Some(&key("upstream/app")));
}
