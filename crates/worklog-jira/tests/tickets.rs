//! The ticket list (paging, the 200-ticket limit, query errors) and single tickets.
#![expect(clippy::unwrap_used, reason = "tests fail loudly")]

mod common;

use common::*;
use serde_json::json;
use worklog_jira::{DEFAULT_QUERY, JiraError, MAX_TICKETS, TicketList, find_ticket, list_tickets};

fn list(jira: &FakeJira) -> Result<TicketList, JiraError> {
    with_api(jira, &classic(), |api| list_tickets(api, QUERY)).0
}

#[test]
fn tickets_hold_only_what_matching_needs() {
    let jira = FakeJira::new(&classic());
    let bare = json!({ "key": "DEMO-13", "fields": { "summary": "No parent" } });
    jira.on(&search(100, None), page(&[issue("DEMO-12"), bare], None));
    let list = list(&jira).unwrap();
    assert!(list.complete);
    let ticket = &list.tickets[0];
    assert_eq!(ticket.key, "DEMO-12");
    assert_eq!(ticket.summary, "Summary of DEMO-12");
    assert_eq!(ticket.issue_type.as_deref(), Some("Task"));
    assert_eq!(ticket.status.as_deref(), Some("In Progress"));
    let parent = ticket.parent.as_ref().unwrap();
    assert_eq!((&*parent.key, &*parent.summary), ("DEMO-1", "The epic"));
    assert_eq!(list.tickets[1].parent, None);
    assert_eq!(list.tickets[1].status, None);
}

#[test]
fn pages_follow_the_token_and_repeated_tickets_count_once() {
    for endpoint in [classic(), scoped()] {
        let jira = FakeJira::new(&endpoint);
        // DEMO-50 was updated between the two requests and is on both pages.
        jira.on(&search(100, None), page(&issues(0, 51), Some("tok/2+")))
            .on(
                &search(100, Some("tok%2F2%2B")),
                page(&issues(50, 80), None),
            );
        let (list, _) = with_api(&jira, &endpoint, |api| list_tickets(api, QUERY));
        let list = list.unwrap();
        assert_eq!(list.tickets.len(), 80);
        assert!(list.complete);
        assert_eq!(
            jira.requests(),
            [
                MYSELF.to_owned(),
                search(100, None),
                search(100, Some("tok%2F2%2B"))
            ]
        );
    }
}

#[test]
fn more_than_200_tickets_are_reported_never_cut_silently() {
    // Exactly 200: complete.
    let jira = FakeJira::new(&classic());
    jira.on(&search(100, None), page(&issues(0, 100), Some("b")))
        .on(&search(100, Some("b")), page(&issues(100, 200), None));
    let exact = list(&jira).unwrap();
    assert_eq!((exact.tickets.len(), exact.complete), (MAX_TICKETS, true));

    // 200 and another page: not complete, and that page is not fetched.
    let jira = FakeJira::new(&classic());
    jira.on(&search(100, None), page(&issues(0, 100), Some("b")))
        .on(&search(100, Some("b")), page(&issues(100, 200), Some("c")));
    let over = list(&jira).unwrap();
    assert_eq!((over.tickets.len(), over.complete), (MAX_TICKETS, false));
    assert_eq!(jira.requests().len(), 3);

    // The limit falls inside the last page.
    let jira = FakeJira::new(&classic());
    jira.on(&search(100, None), page(&issues(0, 90), Some("b")))
        .on(&search(100, Some("b")), page(&issues(90, 180), Some("c")))
        .on(&search(100, Some("c")), page(&issues(180, 201), None));
    let inside = list(&jira).unwrap();
    assert_eq!((inside.tickets.len(), inside.complete), (200, false));
    assert_eq!(inside.tickets[199].key, "DEMO-199");
}

#[test]
fn paging_that_cannot_end_properly_is_an_error() {
    let jira = FakeJira::new(&classic());
    jira.on(&search(100, None), page(&issues(0, 1), Some("b")))
        .on(&search(100, Some("b")), page(&issues(1, 2), Some("b")));
    assert!(matches!(list(&jira), Err(JiraError::Malformed { .. })));

    let jira = FakeJira::new(&classic());
    jira.on(
        &search(100, None),
        ok(json!({ "issues": issues(0, 1), "isLast": false })),
    );
    assert!(matches!(list(&jira), Err(JiraError::Malformed { .. })));
}

#[test]
fn a_rejected_token_is_an_error_and_not_an_empty_list() {
    // Jira answers searches anonymously too; only `myself` shows the token is bad.
    let jira = FakeJira::at(SITE);
    jira.on(MYSELF, status(401, &[]))
        .on(&search(100, None), page(&[], None));
    assert_eq!(list(&jira), Err(JiraError::Unauthorized));
    assert_eq!(jira.requests(), [MYSELF]);
}

#[test]
fn a_query_jira_refuses_says_so() {
    let jira = FakeJira::new(&classic());
    jira.on(&search(100, None), status(400, &[]));
    let err = list(&jira).unwrap_err();
    assert_eq!(err, JiraError::QueryRejected);
    assert!(err.to_string().contains("query"));

    let (empty, _) = with_api(&jira, &classic(), |api| list_tickets(api, "  "));
    assert!(matches!(empty, Err(JiraError::InvalidQuery { .. })));
}

#[test]
fn the_default_query_is_sent_encoded() {
    let jira = FakeJira::new(&classic());
    let (_, _) = with_api(&jira, &classic(), |api| list_tickets(api, DEFAULT_QUERY));
    assert_eq!(
        jira.requests()[1],
        "/rest/api/3/search/jql?jql=assignee%20%3D%20currentUser%28%29%20AND%20%28\
         statusCategory%20%21%3D%20Done%20OR%20updated%20%3E%3D%20-31d%29%20ORDER%20BY%20\
         updated%20DESC&fields=summary,status,issuetype,parent&maxResults=100"
    );
}

#[test]
fn a_ticket_missing_from_the_list_is_found_by_key() {
    let jira = FakeJira::new(&classic());
    jira.on(&issue_path("OLD-7"), ok(issue("DEMO-70")))
        .on(&issue_path("DEMO-8"), status(403, &[]));
    with_api(&jira, &classic(), |api| {
        // A moved ticket answers with its new key.
        assert_eq!(find_ticket(api, "OLD-7").unwrap().key, "DEMO-70");
        assert_eq!(find_ticket(api, "DEMO-404"), Err(JiraError::NotFound));
        assert_eq!(find_ticket(api, "DEMO-8"), Err(JiraError::Forbidden));
        assert_eq!(
            find_ticket(api, "DEMO-1/../../myself"),
            Err(JiraError::InvalidTicketKey)
        );
        assert_eq!(api.requests(), 4, "signs in once; a non-key sends nothing");
    });
}
