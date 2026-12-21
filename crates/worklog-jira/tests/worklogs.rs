//! Adding a worklog (exact body, every outcome, never sent twice) and finding worklogs.
#![expect(clippy::unwrap_used, reason = "tests fail loudly")]

mod common;

use common::*;
use serde_json::{Value, json};
use worklog_http::{HttpError, HttpResponse};
use worklog_jira::{JiraError, NewWorklog, PostError, find_worklog, own_worklogs, post_worklog};

const POST_ID: &str = "0123456789abcdef0123456789abcdef";

fn new<'a>(issue_key: &'a str, comment: &'a str) -> NewWorklog<'a> {
    NewWorklog {
        issue_key,
        started: "2026-01-05T09:02:00.000+0700",
        seconds: 5400,
        comment,
        post_id: POST_ID,
    }
}

fn created(body: Value) -> Result<HttpResponse, HttpError> {
    Ok(HttpResponse::new(201, Vec::new(), body.to_string()))
}

/// Posts one worklog with a token with scopes; returns the result, the number of `POST`s
/// and the waits in seconds.
fn post(
    answers: impl IntoIterator<Item = Result<HttpResponse, HttpError>>,
) -> (Result<String, PostError>, usize, Vec<u64>) {
    let endpoint = scoped();
    let jira = FakeJira::new(&endpoint);
    let writer = FakeWriter::new(&endpoint, answers);
    let (result, waits) = with_api(&jira, &endpoint, |api| {
        post_worklog(api, &writer, &new("DEMO-12", "Fixed it"))
    });
    (result, writer.count(), waits)
}

#[test]
fn the_request_is_exactly_this() {
    for endpoint in [classic(), scoped()] {
        let jira = FakeJira::new(&endpoint);
        let writer = FakeWriter::new(
            &endpoint,
            [
                created(json!({ "id": "10" })),
                created(json!({ "id": "11" })),
            ],
        );
        let (ids, _) = with_api(&jira, &endpoint, |api| {
            [
                post_worklog(api, &writer, &new("DEMO-12", "Fixed \"it\"\n\nand tests")).unwrap(),
                post_worklog(api, &writer, &new("DEMO-13", "")).unwrap(),
            ]
        });
        assert_eq!(ids, ["10", "11"]);
        assert_eq!(
            jira.requests(),
            [MYSELF],
            "signed in once, before the first"
        );
        let sent = writer.sent.lock().unwrap();
        let property = json!([{ "key": "worklog-assistant", "value": { "postId": POST_ID } }]);
        assert_eq!(
            sent[0],
            (
                "/rest/api/3/issue/DEMO-12/worklog?notifyUsers=false".to_owned(),
                json!({
                    "started": "2026-01-05T09:02:00.000+0700",
                    "timeSpentSeconds": 5400,
                    "comment": { "type": "doc", "version": 1, "content": [
                        { "type": "paragraph",
                          "content": [{ "type": "text", "text": "Fixed \"it\"" }] },
                        { "type": "paragraph", "content": [] },
                        { "type": "paragraph",
                          "content": [{ "type": "text", "text": "and tests" }] },
                    ] },
                    "properties": property,
                })
            )
        );
        assert_eq!(
            sent[1].1,
            json!({
                "started": "2026-01-05T09:02:00.000+0700",
                "timeSpentSeconds": 5400,
                "properties": property,
            })
        );
    }
}

#[test]
fn an_unclear_outcome_is_unknown_and_nothing_is_sent_again() {
    for (answer, status) in [
        (Err(HttpError::Timeout), None),
        (Err(HttpError::Connection("reset".to_owned())), None),
        (Err(HttpError::Redirect), None),
        (Err(HttpError::TooLarge { limit: 1 }), None),
        (Err(HttpError::Other), None),
        (Ok(status(408, &[])), Some(408)),
        (Ok(status(500, &[])), Some(500)),
        (Ok(status(503, &[])), Some(503)),
        (created(json!({ "unexpected": true })), Some(201)),
        (created(json!({ "id": "" })), Some(201)),
    ] {
        let label = format!("{answer:?}");
        let (result, posts, waits) = post([answer]);
        assert_eq!(result, Err(PostError::Unknown { status }), "{label}");
        assert_eq!((posts, waits.len()), (1, 0), "{label}");
    }
}

#[test]
fn a_refusal_says_why_and_that_nothing_was_logged() {
    for (code, error) in [
        (400, JiraError::WorklogRejected),
        (
            401,
            JiraError::MissingScope {
                scope: "write:jira-work",
            },
        ),
        (403, JiraError::WorklogForbidden),
        (404, JiraError::NotFound),
        (413, JiraError::WorklogLimit),
        (409, JiraError::UnexpectedStatus { status: 409 }),
    ] {
        let (result, posts, _) = post([Ok(status(code, &[]))]);
        assert_eq!(
            result,
            Err(PostError::NotLogged {
                error,
                status: Some(code)
            })
        );
        assert_eq!(posts, 1);
    }
    for error in [HttpError::HostNotFound, HttpError::Proxy] {
        let (result, posts, _) = post([Err(error.clone())]);
        assert_eq!(
            result,
            Err(PostError::NotLogged {
                error: error.into(),
                status: None
            })
        );
        assert_eq!(posts, 1);
    }
}

#[test]
fn only_a_rate_limit_is_waited_out_and_sent_again() {
    let limited = |seconds| Ok(status(429, &[("Retry-After", seconds)]));
    let (result, posts, waits) = post([limited("7"), created(json!({ "id": "10" }))]);
    assert_eq!((result, posts, waits), (Ok("10".to_owned()), 2, vec![7]));

    // A timeout after the wait is as unclear as any other.
    let (result, posts, _) = post([limited("7"), Err(HttpError::Timeout)]);
    assert_eq!(result, Err(PostError::Unknown { status: None }));
    assert_eq!(posts, 2);

    let (result, posts, waits) = post([limited("3600")]);
    assert!(matches!(
        result,
        Err(PostError::NotLogged {
            error: JiraError::RateLimited { .. },
            status: Some(429)
        })
    ));
    assert_eq!((posts, waits.len()), (1, 0));

    let (result, posts, waits) = post([limited("1"), limited("1"), limited("1"), limited("1")]);
    assert!(matches!(result, Err(PostError::NotLogged { .. })));
    assert_eq!((posts, waits), (4, vec![1, 1, 1]));
}

#[test]
fn nothing_is_sent_without_a_sign_in_or_a_ticket_key() {
    let endpoint = classic();
    let jira = FakeJira::new(&endpoint);
    jira.set(MYSELF, status(401, &[]));
    let writer = FakeWriter::new(&endpoint, []);
    let (results, _) = with_api(&jira, &endpoint, |api| {
        [
            post_worklog(api, &writer, &new("DEMO-12", "x")),
            post_worklog(api, &writer, &new("DEMO-12/../DEMO-13", "x")),
        ]
    });
    assert_eq!(
        results,
        [JiraError::Unauthorized, JiraError::InvalidTicketKey].map(|error| Err(
            PostError::NotLogged {
                error,
                status: None
            }
        ))
    );
    assert_eq!(writer.count(), 0);
}

// ----- finding ---------------------------------------------------------------------------

fn worklog(id: &str, post_id: Option<&str>) -> Value {
    let mut worklog = json!({
        "id": id, "started": "2026-01-05T09:02:00.000+0700", "timeSpentSeconds": 600,
        "author": { "accountId": "someone", "displayName": "SOMEONE" },
        "comment": { "type": "doc", "version": 1, "content": [] },
    });
    if let Some(post_id) = post_id {
        worklog["properties"] = json!([
            { "key": "other", "value": 3 },
            { "key": "worklog-assistant", "value": { "postId": post_id } },
        ]);
    }
    worklog
}

fn worklogs(all: &[Value], total: usize) -> HttpResponse {
    ok(json!({ "startAt": 0, "maxResults": 1000, "total": total, "worklogs": all }))
}

fn search_worklogs(start: usize) -> String {
    format!("/rest/api/3/issue/DEMO-12/worklog?startAt={start}&maxResults=1000&expand=properties")
}

fn find(jira: &FakeJira) -> Result<Option<String>, JiraError> {
    with_api(jira, &scoped(), |api| find_worklog(api, "DEMO-12", POST_ID)).0
}

#[test]
fn a_post_id_is_found_on_any_page_or_not_at_all() {
    let jira = FakeJira::new(&scoped());
    jira.on(
        &search_worklogs(0),
        worklogs(&[worklog("1", None), worklog("2", Some("other"))], 3),
    )
    .on(
        &search_worklogs(2),
        worklogs(&[worklog("3", Some(POST_ID))], 3),
    );
    assert_eq!(find(&jira), Ok(Some("3".to_owned())));

    let jira = FakeJira::new(&scoped());
    jira.on(
        &search_worklogs(0),
        worklogs(&[worklog("1", Some("other"))], 1),
    );
    assert_eq!(find(&jira), Ok(None));
    let jira = FakeJira::new(&scoped());
    jira.on(&search_worklogs(0), worklogs(&[], 0));
    assert_eq!(find(&jira), Ok(None));
}

#[test]
fn not_found_is_never_said_of_an_incomplete_list() {
    // A page that stays empty, and a total that changes between two pages.
    for second in [worklogs(&[], 2), worklogs(&[worklog("2", None)], 3)] {
        let jira = FakeJira::new(&scoped());
        jira.on(&search_worklogs(0), worklogs(&[worklog("1", None)], 2))
            .on(&search_worklogs(1), second);
        assert!(matches!(find(&jira), Err(JiraError::Malformed { .. })));
    }
    for (code, error) in [
        (404, JiraError::NotFound),
        (
            401,
            JiraError::MissingScope {
                scope: "read:jira-work",
            },
        ),
    ] {
        let jira = FakeJira::new(&scoped());
        jira.on(&search_worklogs(0), status(code, &[]));
        assert_eq!(find(&jira), Err(error));
    }
    // A rejected token could otherwise look like an empty ticket.
    let jira = FakeJira::new(&scoped());
    jira.set(MYSELF, status(401, &[]))
        .on(&search_worklogs(0), worklogs(&[], 0));
    assert_eq!(find(&jira), Err(JiraError::Unauthorized));
}

#[test]
fn own_worklogs_are_those_of_the_account_in_the_range() {
    let from = "2026-01-04T17:00:00Z".parse().unwrap();
    let to = "2026-01-05T17:00:00Z".parse().unwrap();
    let at = |account: &str, started: &str| {
        json!({ "id": "1", "author": { "accountId": account }, "started": started,
                "timeSpentSeconds": 600 })
    };
    let jira = FakeJira::new(&classic());
    jira.on(
        "/rest/api/3/issue/DEMO-12/worklog?startAt=0&maxResults=1000\
         &startedAfter=1767545999999&startedBefore=1767632400001",
        worklogs(
            &[
                at("me", "2026-01-05T00:00:00.000+0700"),
                at("me", "2026-01-05T16:59:59.000+0000"),
                at("me", "2026-01-06T00:00:00.000+0700"),
                at("me", "2026-01-04T16:59:59.999+0000"),
                at("someone", "2026-01-05T09:00:00.000+0700"),
                json!({ "id": "2" }),
            ],
            6,
        ),
    );
    let (own, _) = with_api(&jira, &classic(), |api| {
        own_worklogs(api, "DEMO-12", "me", from, to).unwrap()
    });
    assert_eq!(
        own.iter().map(|w| w.seconds).collect::<Vec<_>>(),
        [600, 600]
    );
}
