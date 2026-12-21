//! Your tickets: the list for matching entries, and single tickets an entry names.

use std::collections::HashSet;

use crate::api::{JiraApi, SCOPE_WORK, encode_query};
use crate::connect::ensure_signed_in;
use crate::error::JiraError;
use crate::wire;

/// The ticket query a new connection starts with.
pub const DEFAULT_QUERY: &str = "assignee = currentUser() AND (statusCategory != Done OR \
                                 updated >= -31d) ORDER BY updated DESC";

/// Most tickets a list holds.
pub const MAX_TICKETS: usize = 200;

/// Tickets asked for per page. Jira may send fewer.
const PAGE_SIZE: usize = 100;
/// Pages read at most, in case Jira sends very small ones.
const MAX_PAGES: usize = 40;
/// Longest query accepted; it travels in the URL.
const MAX_QUERY_BYTES: usize = 2000;
const FIELDS: &str = "summary,status,issuetype,parent";

/// A Jira ticket: only what matching and display need.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ticket {
    /// `DEMO-12`.
    pub key: String,
    /// Title; empty when Jira does not send one.
    pub summary: String,
    /// `Task`, `Bug`, …
    pub issue_type: Option<String>,
    /// `In Progress`, …
    pub status: Option<String>,
    /// Its epic, or the ticket a subtask belongs to.
    pub parent: Option<TicketParent>,
}

/// A ticket's parent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TicketParent {
    /// `DEMO-1`.
    pub key: String,
    /// Title; empty when Jira does not send one.
    pub summary: String,
}

impl From<wire::Issue> for Ticket {
    fn from(issue: wire::Issue) -> Self {
        let fields = issue.fields;
        Self {
            key: issue.key,
            summary: fields.summary.unwrap_or_default(),
            issue_type: fields.issuetype.map(|kind| kind.name),
            status: fields.status.map(|status| status.name),
            parent: fields.parent.map(|parent| TicketParent {
                key: parent.key,
                summary: parent.fields.summary.unwrap_or_default(),
            }),
        }
    }
}

/// The result of [`list_tickets`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TicketList {
    /// Tickets in the order of the query, each once.
    pub tickets: Vec<Ticket>,
    /// `false` when the query matches more tickets than are listed. Say so wherever the
    /// list is used.
    pub complete: bool,
}

/// Checks a ticket query without asking Jira, and returns it trimmed.
///
/// # Errors
/// [`JiraError::InvalidQuery`] when it is empty or too long. Whether it is valid JQL only
/// Jira can tell.
pub fn check_query(query: &str) -> Result<&str, JiraError> {
    let query = query.trim();
    if query.is_empty() {
        return Err(JiraError::InvalidQuery {
            reason: "it is empty",
        });
    }
    if query.len() > MAX_QUERY_BYTES {
        return Err(JiraError::InvalidQuery {
            reason: "it is too long (2,000 characters at most)",
        });
    }
    Ok(query)
}

/// The path of one search page.
pub(crate) fn search_path(
    query: &str,
    max_results: usize,
    page_token: Option<&str>,
) -> Result<String, JiraError> {
    let query = check_query(query)?;
    let mut path = format!(
        "/rest/api/3/search/jql?jql={}&fields={FIELDS}&maxResults={max_results}",
        encode_query(query)
    );
    if let Some(token) = page_token {
        path.push_str("&nextPageToken=");
        path.push_str(&encode_query(token));
    }
    Ok(path)
}

/// One search page. The caller has signed in.
pub(crate) fn search(api: &JiraApi<'_>, path: &str) -> Result<wire::SearchPage, JiraError> {
    match api.get_json(path, SCOPE_WORK) {
        Err(JiraError::BadRequest) => Err(JiraError::QueryRejected),
        result => result,
    }
}

/// The tickets that `query` (JQL) matches, up to [`MAX_TICKETS`];
/// [`TicketList::complete`] says whether that was all of them. Signs in first, so a
/// rejected token is an error and never an empty list.
///
/// # Errors
/// [`JiraError::InvalidQuery`] and [`JiraError::QueryRejected`] for a query that cannot be
/// used; other request errors.
pub fn list_tickets(api: &JiraApi<'_>, query: &str) -> Result<TicketList, JiraError> {
    let mut path = search_path(query, PAGE_SIZE, None)?;
    ensure_signed_in(api)?;
    let mut tickets: Vec<Ticket> = Vec::new();
    // A ticket updated between two pages can appear on both.
    let mut seen = HashSet::new();
    let mut previous_token = None;
    for _ in 0..MAX_PAGES {
        let page = search(api, &path)?;
        for issue in page.issues {
            if !seen.insert(issue.key.clone()) {
                continue;
            }
            if tickets.len() == MAX_TICKETS {
                return Ok(TicketList {
                    tickets,
                    complete: false,
                });
            }
            tickets.push(issue.into());
        }
        let Some(token) = page.next_page_token.filter(|_| page.is_last != Some(true)) else {
            if page.is_last == Some(false) {
                return Err(JiraError::Malformed {
                    what: "more tickets, but no next page",
                });
            }
            return Ok(TicketList {
                tickets,
                complete: true,
            });
        };
        if tickets.len() == MAX_TICKETS {
            break;
        }
        if previous_token.as_ref() == Some(&token) {
            return Err(JiraError::Malformed {
                what: "the same page twice",
            });
        }
        path = search_path(query, PAGE_SIZE, Some(&token))?;
        previous_token = Some(token);
    }
    Ok(TicketList {
        tickets,
        complete: false,
    })
}

/// One ticket by key (`GET /rest/api/3/issue/{key}`), for a key an entry names that is not
/// in the list. Signs in first. When a ticket was moved, the result has its new key.
///
/// # Errors
/// [`JiraError::InvalidTicketKey`] for anything but a key, [`JiraError::NotFound`] when it
/// does not exist or you may not see it; other request errors.
pub fn find_ticket(api: &JiraApi<'_>, key: &str) -> Result<Ticket, JiraError> {
    if !is_ticket_key(key) {
        return Err(JiraError::InvalidTicketKey);
    }
    ensure_signed_in(api)?;
    let path = format!("/rest/api/3/issue/{key}?fields={FIELDS}");
    api.get_json::<wire::Issue>(&path, SCOPE_WORK)
        .map(Ticket::from)
}

/// `[A-Z][A-Z0-9_]*-[0-9]+`: safe in the path as it is.
pub(crate) fn is_ticket_key(text: &str) -> bool {
    let Some((project, number)) = text.split_once('-') else {
        return false;
    };
    text.len() <= 64
        && project.starts_with(|c: char| c.is_ascii_uppercase())
        && project
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        && !number.is_empty()
        && number.bytes().all(|b| b.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_ticket_keys_reach_the_path() {
        for key in ["DEMO-12", "A1-1", "MY_PROJ-7"] {
            assert!(is_ticket_key(key), "{key}");
        }
        for text in [
            "",
            "DEMO",
            "DEMO-",
            "-1",
            "demo-1",
            "1A-1",
            "DEMO-1/x",
            "DEMO-1?x",
            "../DEMO-1",
            "DEMO-1-2",
            "DEMO-1 ",
        ] {
            assert!(!is_ticket_key(text), "{text}");
        }
    }

    #[test]
    fn the_default_query_is_the_one_of_the_proposal() {
        assert_eq!(
            DEFAULT_QUERY,
            "assignee = currentUser() AND (statusCategory != Done OR updated >= -31d) \
             ORDER BY updated DESC"
        );
    }

    #[test]
    fn queries_are_encoded_and_bounded() {
        let path = search_path(" project = \"A&B\" ", 5, Some("a+b/c=")).unwrap();
        assert_eq!(
            path,
            "/rest/api/3/search/jql?jql=project%20%3D%20%22A%26B%22\
             &fields=summary,status,issuetype,parent&maxResults=5&nextPageToken=a%2Bb%2Fc%3D"
        );
        for query in ["  ", &"x".repeat(2001)] {
            let err = search_path(query, 5, None).unwrap_err();
            assert!(matches!(err, JiraError::InvalidQuery { .. }));
        }
    }
}
