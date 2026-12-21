//! Jira Cloud connection commands (ADR-0022): connect one site, replace or remove its
//! token, check access, and list tickets to judge the ticket query. Everything here only
//! reads from Jira; `posting` adds and removes worklogs through [`with_client`].
//!
//! The token arrives from the frontend once, is wrapped in [`Secret`] at once, checked
//! against Jira and stored only in the Windows Credential Manager. It is never returned,
//! logged or written to SQLite; the email address is never logged. Requests run on a
//! worker thread, and no database connection is open while they do.

use std::path::Path;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tauri::State;
use worklog_credentials::{CredentialStore, Secret, WindowsCredentialStore};
use worklog_http::{HttpClient, UreqClient, UreqWriteClient, WriteClient};
use worklog_jira::{
    AccessReport, AccountEmail, CloudId, DEFAULT_QUERY, JiraApi, JiraEndpoint, JiraError, JiraSite,
    MAX_TICKETS, SystemWaiter, TicketList, TokenKind, WaitPolicy, Waiter, check_access,
    check_query, find_cloud_id, list_tickets,
};
use worklog_storage::{
    JiraAuthKind, JiraConnection, JiraConnectionError, JiraToken, NewJiraConnection, SqliteStore,
};

use crate::commands::{blocking, open};
use crate::error::CommandError;
use crate::state::AppState;

/// How the token was created, as you say; the app cannot tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TokenKindView {
    Scoped,
    Classic,
}

/// The Jira connection.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JiraConnectionView {
    /// `demo.atlassian.net`.
    site: String,
    account_name: String,
    email: String,
    token_kind: TokenKindView,
    cloud_id: Option<String>,
    query: String,
    created_at: DateTime<Utc>,
    /// Whether the Credential Manager still holds its token.
    token_stored: bool,
    /// Why the token could not be read, if it could not.
    token_error: Option<String>,
}

/// Everything the Jira panel shows before it asks Jira anything.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JiraOverview {
    connection: Option<JiraConnectionView>,
    default_query: &'static str,
    /// Most tickets a list holds.
    ticket_limit: usize,
}

/// One request's answer in an access check.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JiraEndpointCheckView {
    endpoint: &'static str,
    purpose: &'static str,
    allowed: bool,
    error_code: Option<&'static str>,
    error_detail: Option<String>,
}

/// Result of an access check.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JiraAccessView {
    account_name: String,
    /// `None` when it could not be read.
    time_tracking: Option<bool>,
    endpoints: Vec<JiraEndpointCheckView>,
    warnings: Vec<String>,
}

/// Result of connecting or replacing the token.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JiraTokenResult {
    access: JiraAccessView,
    overview: JiraOverview,
}

/// One ticket.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JiraTicketView {
    key: String,
    summary: String,
    issue_type: Option<String>,
    status: Option<String>,
    parent_key: Option<String>,
    parent_summary: Option<String>,
}

/// The tickets a query finds.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JiraTicketsView {
    tickets: Vec<JiraTicketView>,
    /// `false` when the query matches more tickets than are listed.
    complete: bool,
}

/// A token as entered, checked for form but not yet by Jira.
#[derive(Debug)]
struct EnteredToken {
    secret: Secret,
    kind: TokenKind,
    /// Entered by hand; otherwise looked up when needed.
    cloud_id: Option<CloudId>,
}

/// What the work needs from outside, so tests can replace it.
pub(crate) struct Outside<'a> {
    /// Used by `posting` only.
    pub(crate) writer: &'a dyn WriteClient,
    pub(crate) http: &'a dyn HttpClient,
    pub(crate) waiter: &'a dyn Waiter,
    pub(crate) credentials: &'a mut dyn CredentialStore,
}

/// Runs `work` with the real Jira and Credential Manager.
pub(crate) fn with_outside<T>(work: impl FnOnce(&mut Outside<'_>) -> T) -> T {
    work(&mut Outside {
        writer: &UreqWriteClient::default(),
        http: &UreqClient::default(),
        waiter: &SystemWaiter,
        credentials: &mut WindowsCredentialStore::new(),
    })
}

pub(crate) fn jira_error(err: JiraError) -> CommandError {
    CommandError::InvalidInput(err.to_string())
}

/// Wraps the token, trimmed in place so that no second copy is left in memory.
fn secret(mut token: String) -> Result<Secret, CommandError> {
    token.truncate(token.trim_end().len());
    let leading = token.len() - token.trim_start().len();
    token.drain(..leading);
    Secret::new(token).map_err(|err| CommandError::InvalidInput(err.to_string()))
}

impl EnteredToken {
    fn new(
        token: String,
        kind: TokenKindView,
        cloud_id: Option<&str>,
    ) -> Result<Self, CommandError> {
        // First, so the token is wrapped (and zeroed) whatever else is wrong.
        let secret = secret(token)?;
        let cloud_id = cloud_id
            .filter(|text| !text.trim().is_empty())
            .map(CloudId::parse)
            .transpose()
            .map_err(jira_error)?;
        Ok(match kind {
            TokenKindView::Scoped => Self {
                secret,
                kind: TokenKind::Scoped,
                cloud_id,
            },
            TokenKindView::Classic => Self {
                secret,
                kind: TokenKind::Classic,
                cloud_id: None,
            },
        })
    }

    fn checked<'a>(&'a self, details: &'a Checked) -> JiraToken<'a> {
        JiraToken {
            secret: &self.secret,
            auth_kind: match self.kind {
                TokenKind::Scoped => JiraAuthKind::Scoped,
                TokenKind::Classic => JiraAuthKind::Classic,
            },
            cloud_id: details.cloud_id.as_ref().map(CloudId::as_str),
            account_id: &details.report.account.account_id,
            account_name: &details.report.account.display_name,
        }
    }
}

/// What Jira said about an entered token.
struct Checked {
    cloud_id: Option<CloudId>,
    report: AccessReport,
}

/// Checks an entered token against Jira, finding the cloud ID first when the token needs
/// one and it is not `known`.
fn check_token(
    outside: &Outside<'_>,
    site: &JiraSite,
    email: &AccountEmail,
    token: &EnteredToken,
    known: Option<CloudId>,
    query: &str,
) -> Result<Checked, CommandError> {
    let policy = WaitPolicy::default();
    let (endpoint, cloud_id) = match token.kind {
        TokenKind::Classic => (JiraEndpoint::classic(site), None),
        TokenKind::Scoped => {
            let id = match token.cloud_id.clone().or(known) {
                Some(id) => id,
                None => {
                    find_cloud_id(outside.http, site, outside.waiter, policy).map_err(jira_error)?
                }
            };
            (JiraEndpoint::scoped(&id), Some(id))
        }
    };
    let api = JiraApi::new(
        outside.http,
        &endpoint,
        email,
        &token.secret,
        outside.waiter,
        policy,
    );
    let report = check_access(&api, query).map_err(jira_error)?;
    Ok(Checked { cloud_id, report })
}

fn access_view(report: AccessReport) -> JiraAccessView {
    JiraAccessView {
        account_name: report.account.display_name,
        time_tracking: report.time_tracking,
        endpoints: report
            .endpoints
            .into_iter()
            .map(|check| JiraEndpointCheckView {
                endpoint: check.endpoint,
                purpose: check.purpose,
                allowed: check.error.is_none(),
                error_code: check.error.as_ref().map(JiraError::code),
                error_detail: check.error.map(|err| err.to_string()),
            })
            .collect(),
        warnings: report.warnings,
    }
}

fn required(store: &SqliteStore) -> Result<JiraConnection, CommandError> {
    store
        .jira_connection()?
        .ok_or_else(|| JiraConnectionError::NotFound.into())
}

/// Stored details are checked when they are entered, so this fails only on a damaged row.
fn stored<T>(result: Result<T, JiraError>) -> Result<T, CommandError> {
    result.map_err(|err| CommandError::Internal(format!("stored Jira connection: {err}")))
}

fn overview(
    store: &SqliteStore,
    credentials: &dyn CredentialStore,
) -> Result<JiraOverview, CommandError> {
    let connection = store.jira_connection()?.map(|connection| {
        let (token_stored, token_error) = match store.jira_token(credentials, &connection) {
            Ok(secret) => (secret.is_some(), None),
            Err(err) => (false, Some(err.to_string())),
        };
        JiraConnectionView {
            site: connection.site,
            account_name: connection.account_name,
            email: connection.email,
            token_kind: match connection.auth_kind {
                JiraAuthKind::Scoped => TokenKindView::Scoped,
                JiraAuthKind::Classic => TokenKindView::Classic,
            },
            cloud_id: connection.cloud_id,
            query: connection.jql,
            created_at: connection.created_at,
            token_stored,
            token_error,
        }
    });
    Ok(JiraOverview {
        connection,
        default_query: DEFAULT_QUERY,
        ticket_limit: MAX_TICKETS,
    })
}

fn load(db: &Path, outside: &mut Outside<'_>) -> Result<JiraOverview, CommandError> {
    let mut store = open(db)?;
    // Left by a crash while connecting. Failing to tidy up must not hide the connection.
    if let Err(err) = store.delete_leftover_jira_tokens(outside.credentials) {
        tracing::warn!(error = %err, "could not look for leftover Jira tokens");
    }
    overview(&store, outside.credentials)
}

fn connect(
    db: &Path,
    outside: &mut Outside<'_>,
    site: &JiraSite,
    email: &AccountEmail,
    token: &EnteredToken,
) -> Result<JiraTokenResult, CommandError> {
    // Before asking Jira; adding checks again inside its transaction.
    if open(db)?.jira_connection()?.is_some() {
        return Err(JiraConnectionError::AlreadyConnected.into());
    }
    let checked = check_token(outside, site, email, token, None, DEFAULT_QUERY)?;
    let mut store = open(db)?;
    store.add_jira_connection(
        outside.credentials,
        &NewJiraConnection {
            site: site.host(),
            email: email.as_str(),
            jql: DEFAULT_QUERY,
            token: token.checked(&checked),
        },
        Utc::now(),
    )?;
    Ok(JiraTokenResult {
        access: access_view(checked.report),
        overview: overview(&store, outside.credentials)?,
    })
}

fn replace(
    db: &Path,
    outside: &mut Outside<'_>,
    token: &EnteredToken,
) -> Result<JiraTokenResult, CommandError> {
    let connection = required(&open(db)?)?;
    let site = stored(JiraSite::parse(&connection.site))?;
    let email = stored(AccountEmail::parse(&connection.email))?;
    let known = stored(
        connection
            .cloud_id
            .as_deref()
            .map(CloudId::parse)
            .transpose(),
    )?;
    let checked = check_token(outside, &site, &email, token, known, &connection.jql)?;
    let mut store = open(db)?;
    store.replace_jira_token(outside.credentials, connection.id, &token.checked(&checked))?;
    Ok(JiraTokenResult {
        access: access_view(checked.report),
        overview: overview(&store, outside.credentials)?,
    })
}

fn remove(db: &Path, outside: &mut Outside<'_>) -> Result<JiraOverview, CommandError> {
    let mut store = open(db)?;
    let connection = required(&store)?;
    store.remove_jira_connection(outside.credentials, connection.id)?;
    overview(&store, outside.credentials)
}

/// Runs `work` with a client for the stored connection. The database is closed first.
pub(crate) fn with_client<T>(
    db: &Path,
    outside: &Outside<'_>,
    work: impl FnOnce(&JiraApi<'_>, &JiraConnection) -> Result<T, CommandError>,
) -> Result<T, CommandError> {
    let store = open(db)?;
    let connection = required(&store)?;
    let secret = store
        .jira_token(outside.credentials, &connection)?
        .ok_or_else(|| {
            CommandError::InvalidInput(
                "the Jira token is missing from Windows Credential Manager; enter it again \
                 with Replace token"
                    .to_owned(),
            )
        })?;
    drop(store);
    let email = stored(AccountEmail::parse(&connection.email))?;
    let endpoint = match connection.auth_kind {
        JiraAuthKind::Classic => JiraEndpoint::classic(&stored(JiraSite::parse(&connection.site))?),
        JiraAuthKind::Scoped => {
            let id = connection.cloud_id.as_deref().unwrap_or_default();
            JiraEndpoint::scoped(&stored(CloudId::parse(id))?)
        }
    };
    let api = JiraApi::new(
        outside.http,
        &endpoint,
        &email,
        &secret,
        outside.waiter,
        WaitPolicy::default(),
    );
    work(&api, &connection)
}

fn tickets(
    db: &Path,
    outside: &Outside<'_>,
    query: Option<&str>,
) -> Result<JiraTicketsView, CommandError> {
    let TicketList { tickets, complete } = with_client(db, outside, |api, connection| {
        list_tickets(api, query.unwrap_or(&connection.jql)).map_err(jira_error)
    })?;
    Ok(JiraTicketsView {
        tickets: tickets
            .into_iter()
            .map(|ticket| {
                let (parent_key, parent_summary) =
                    ticket.parent.map(|p| (p.key, p.summary)).unzip();
                JiraTicketView {
                    key: ticket.key,
                    summary: ticket.summary,
                    issue_type: ticket.issue_type,
                    status: ticket.status,
                    parent_key,
                    parent_summary,
                }
            })
            .collect(),
        complete,
    })
}

fn save_query(db: &Path, outside: &Outside<'_>, query: &str) -> Result<JiraOverview, CommandError> {
    let query = check_query(query).map_err(jira_error)?;
    let mut store = open(db)?;
    let connection = required(&store)?;
    store.set_jira_query(connection.id, query)?;
    overview(&store, outside.credentials)
}

/// The Jira connection, if there is one. Asks Jira nothing.
#[tauri::command]
pub async fn get_jira_overview(state: State<'_, AppState>) -> Result<JiraOverview, CommandError> {
    let db = state.db_path.clone();
    blocking(move || with_outside(|outside| load(&db, outside))).await
}

/// Connects a Jira Cloud site. The token is checked first; nothing is stored unless Jira
/// accepts it. Missing scopes are reported in the result and do not stop it.
#[tauri::command]
pub async fn add_jira_connection(
    state: State<'_, AppState>,
    site: String,
    email: String,
    token: String,
    token_kind: TokenKindView,
    cloud_id: Option<String>,
) -> Result<JiraTokenResult, CommandError> {
    let token = EnteredToken::new(token, token_kind, cloud_id.as_deref())?;
    let site = JiraSite::parse(&site).map_err(jira_error)?;
    let email = AccountEmail::parse(&email).map_err(jira_error)?;
    let db = state.db_path.clone();
    blocking(move || with_outside(|outside| connect(&db, outside, &site, &email, &token))).await
}

/// Replaces the connection's token. The new one must belong to the same account; it may
/// be of the other kind.
#[tauri::command]
pub async fn replace_jira_token(
    state: State<'_, AppState>,
    token: String,
    token_kind: TokenKindView,
    cloud_id: Option<String>,
) -> Result<JiraTokenResult, CommandError> {
    let token = EnteredToken::new(token, token_kind, cloud_id.as_deref())?;
    let db = state.db_path.clone();
    blocking(move || with_outside(|outside| replace(&db, outside, &token))).await
}

/// Removes the connection and its token. Worklogs recorded as posted are kept.
#[tauri::command]
pub async fn remove_jira_connection(
    state: State<'_, AppState>,
) -> Result<JiraOverview, CommandError> {
    let db = state.db_path.clone();
    blocking(move || with_outside(|outside| remove(&db, outside))).await
}

/// Makes each request the app reads with once and reports whether it answered. Nothing is
/// stored.
#[tauri::command]
pub async fn check_jira_access(state: State<'_, AppState>) -> Result<JiraAccessView, CommandError> {
    let db = state.db_path.clone();
    blocking(move || {
        with_outside(|outside| {
            with_client(&db, outside, |api, connection| {
                check_access(api, &connection.jql).map_err(jira_error)
            })
            .map(access_view)
        })
    })
    .await
}

/// The tickets found by `query`, or by the saved query when it is left out. Nothing is
/// stored, so a query can be tried before saving it.
#[tauri::command]
pub async fn list_jira_tickets(
    state: State<'_, AppState>,
    query: Option<String>,
) -> Result<JiraTicketsView, CommandError> {
    let db = state.db_path.clone();
    blocking(move || with_outside(|outside| tickets(&db, outside, query.as_deref()))).await
}

/// Saves the ticket query. Jira is not asked whether it is valid.
#[tauri::command]
pub async fn set_jira_query(
    state: State<'_, AppState>,
    query: String,
) -> Result<JiraOverview, CommandError> {
    let db = state.db_path.clone();
    blocking(move || with_outside(|outside| save_query(&db, outside, &query))).await
}

/// For tests of commands that only read.
#[cfg(test)]
#[derive(Debug)]
pub(crate) struct NoWrites;

#[cfg(test)]
impl WriteClient for NoWrites {
    fn post_json(
        &self,
        _: &str,
        _: &[(&str, &str)],
        _: worklog_http::Auth<'_>,
        _: &str,
    ) -> Result<worklog_http::HttpResponse, worklog_http::HttpError> {
        panic!("this command only reads")
    }

    fn delete(
        &self,
        _: &str,
        _: &[(&str, &str)],
        _: worklog_http::Auth<'_>,
    ) -> Result<worklog_http::HttpResponse, worklog_http::HttpError> {
        panic!("this command only reads")
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Mutex;
    use std::time::Duration;

    use serde_json::{Value, json};
    use worklog_credentials::{CredentialName, CredentialProvider, MemoryCredentialStore};
    use worklog_http::{Auth, HttpError, HttpResponse};

    use super::*;

    const TOKEN: &str = "ATATT_CommandTokenMustNeverReturn_01";
    const ROTATED: &str = "ATATT_RotatedCommandToken_02";
    const EMAIL: &str = "me@corp.example";
    const CLOUD_ID: &str = "11223344-a1b2-3b33-c444-def123456789";
    const SITE: &str = "https://demo.atlassian.net";
    const GATEWAY: &str = "https://api.atlassian.com/ex/jira/11223344-a1b2-3b33-c444-def123456789";

    /// Answers by the part of the path that names the request. While a request runs, the
    /// database must be free: each one takes the write lock to prove it.
    #[derive(Debug)]
    struct FakeJira {
        db: PathBuf,
        account: Mutex<&'static str>,
        tenant_info: bool,
        requests: Mutex<Vec<String>>,
    }

    impl HttpClient for FakeJira {
        fn get(
            &self,
            url: &str,
            _headers: &[(&str, &str)],
            auth: Option<Auth<'_>>,
        ) -> Result<HttpResponse, HttpError> {
            let path = url.split('?').next().unwrap().to_owned();
            let ok = |body: Value| Ok(HttpResponse::new(200, Vec::new(), body.to_string()));
            let refuse = |status| Ok(HttpResponse::new(status, Vec::new(), "{}".to_owned()));
            self.requests.lock().unwrap().push(path.clone());
            let options = worklog_storage::StoreOptions {
                busy_timeout: Duration::ZERO,
                max_busy_retries: 0,
                retry_backoff: Duration::ZERO,
            };
            let mut other = SqliteStore::open(
                &self.db,
                worklog_storage::OpenMode::ReadWriteMigrate,
                options,
            )
            .unwrap();
            assert!(!matches!(
                other.set_jira_query(worklog_storage::JiraConnectionId(-1), "x"),
                Err(JiraConnectionError::Store(_))
            ));
            if path.ends_with("/_edge/tenant_info") {
                assert!(auth.is_none(), "the cloud ID is asked without the token");
                return if self.tenant_info {
                    ok(json!({ "cloudId": CLOUD_ID }))
                } else {
                    refuse(404)
                };
            }
            match auth {
                Some(Auth::Basic { user, token }) => {
                    assert_eq!(user, EMAIL);
                    if ![TOKEN, ROTATED].contains(&token.expose()) {
                        return refuse(401);
                    }
                }
                _ => panic!("Jira uses Basic authentication"),
            }
            if path.ends_with("/myself") {
                ok(json!({ "accountId": *self.account.lock().unwrap(), "displayName": "Mia" }))
            } else if path.ends_with("/configuration") {
                ok(json!({ "timeTrackingEnabled": false }))
            } else if path.ends_with("/search/jql") {
                if url.contains("jql=broken") {
                    return refuse(400);
                }
                ok(
                    json!({ "isLast": true, "issues": [{ "key": "DEMO-12", "fields": {
                    "summary": "Cart total", "issuetype": { "name": "Bug" },
                    "parent": { "key": "DEMO-1", "fields": { "summary": "Checkout" } } } }] }),
                )
            } else {
                refuse(404)
            }
        }
    }

    #[derive(Debug)]
    struct NoWait;

    impl Waiter for NoWait {
        fn now(&self) -> DateTime<Utc> {
            Utc::now()
        }
        fn wait(&self, _: Duration) {}
    }

    struct Fixture {
        _dir: tempfile::TempDir,
        db: PathBuf,
        jira: FakeJira,
        credentials: MemoryCredentialStore,
    }

    impl Fixture {
        fn new(tenant_info: bool) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let db = dir.path().join("worklog.db");
            drop(open(&db).unwrap());
            Self {
                _dir: dir,
                jira: FakeJira {
                    db: db.clone(),
                    account: Mutex::new("account-1"),
                    tenant_info,
                    requests: Mutex::default(),
                },
                db,
                credentials: MemoryCredentialStore::new(),
            }
        }

        fn run<T>(&mut self, work: impl FnOnce(&Path, &mut Outside<'_>) -> T) -> T {
            work(
                &self.db,
                &mut Outside {
                    writer: &NoWrites,
                    http: &self.jira,
                    waiter: &NoWait,
                    credentials: &mut self.credentials,
                },
            )
        }

        fn connect(
            &mut self,
            token: &str,
            kind: TokenKindView,
            cloud_id: Option<&str>,
        ) -> Result<JiraTokenResult, CommandError> {
            let token = EnteredToken::new(token.to_owned(), kind, cloud_id)?;
            let site = JiraSite::parse(SITE).unwrap();
            let email = AccountEmail::parse(EMAIL).unwrap();
            self.run(|db, outside| connect(db, outside, &site, &email, &token))
        }

        fn replace(
            &mut self,
            token: &str,
            kind: TokenKindView,
        ) -> Result<JiraTokenResult, CommandError> {
            let token = EnteredToken::new(token.to_owned(), kind, None)?;
            self.run(|db, outside| replace(db, outside, &token))
        }

        fn connection(&self) -> Option<JiraConnection> {
            open(&self.db).unwrap().jira_connection().unwrap()
        }

        fn stored_token(&self) -> Option<String> {
            let name = self.connection()?.credential_name;
            let secret = self.credentials.get(&name).unwrap()?;
            Some(secret.expose().to_owned())
        }

        fn requests(&self) -> Vec<String> {
            std::mem::take(&mut self.jira.requests.lock().unwrap())
        }
    }

    fn message<T: std::fmt::Debug>(result: Result<T, CommandError>) -> String {
        result.unwrap_err().to_string()
    }

    #[test]
    fn a_scoped_token_uses_the_cloud_id_that_was_found_and_stores_it() {
        let mut fixture = Fixture::new(true);
        let result = fixture
            .connect(&format!(" {TOKEN}\n"), TokenKindView::Scoped, Some("  "))
            .unwrap();
        let json = serde_json::to_value(&result).unwrap();
        assert!(!json.to_string().contains(TOKEN), "never returned");
        assert_eq!(json["access"]["accountName"], "Mia");
        assert_eq!(json["access"]["timeTracking"], false);
        assert_eq!(json["access"]["warnings"].as_array().unwrap().len(), 1);
        let connection = &json["overview"]["connection"];
        assert_eq!(connection["site"], "demo.atlassian.net");
        assert_eq!(connection["tokenKind"], "scoped");
        assert_eq!(connection["cloudId"], CLOUD_ID);
        assert_eq!(connection["query"], DEFAULT_QUERY);
        assert_eq!(connection["tokenStored"], true);
        assert_eq!(fixture.stored_token().as_deref(), Some(TOKEN));
        let requests = fixture.requests();
        assert_eq!(requests[0], format!("{SITE}/_edge/tenant_info"));
        assert!(requests[1..].iter().all(|url| url.starts_with(GATEWAY)));
    }

    #[test]
    fn a_cloud_id_entered_by_hand_is_used_without_asking() {
        let mut fixture = Fixture::new(false);
        assert!(
            message(fixture.connect(TOKEN, TokenKindView::Scoped, None)).contains("cloud ID"),
            "the lookup fails and nothing is stored"
        );
        assert_eq!(fixture.connection(), None);
        fixture.requests();
        fixture
            .connect(TOKEN, TokenKindView::Scoped, Some(CLOUD_ID))
            .unwrap();
        assert!(
            fixture
                .requests()
                .iter()
                .all(|url| url.starts_with(GATEWAY))
        );
        assert_eq!(
            fixture.connection().unwrap().cloud_id.as_deref(),
            Some(CLOUD_ID)
        );
    }

    #[test]
    fn a_classic_token_uses_the_site_and_is_warned_about() {
        let mut fixture = Fixture::new(false);
        let result = fixture
            .connect(TOKEN, TokenKindView::Classic, None)
            .unwrap();
        assert!(result.access.warnings[0].contains("no scopes"));
        assert!(fixture.requests().iter().all(|url| url.starts_with(SITE)));
        assert_eq!(fixture.connection().unwrap().cloud_id, None);
    }

    #[test]
    fn a_rejected_token_stores_nothing() {
        let mut fixture = Fixture::new(true);
        let err = message(fixture.connect("wrong", TokenKindView::Scoped, None));
        assert!(err.contains("401"), "{err}");
        assert_eq!(fixture.connection(), None);
        assert!(fixture.credentials.list().unwrap().is_empty());
    }

    #[test]
    fn a_second_connection_is_refused_before_asking_jira() {
        let mut fixture = Fixture::new(true);
        fixture.connect(TOKEN, TokenKindView::Scoped, None).unwrap();
        fixture.requests();
        let err = message(fixture.connect(ROTATED, TokenKindView::Scoped, None));
        assert!(err.contains("already connected"), "{err}");
        assert!(fixture.requests().is_empty());
        assert_eq!(fixture.stored_token().as_deref(), Some(TOKEN));
    }

    #[test]
    fn a_replacement_must_belong_to_the_same_account() {
        let mut fixture = Fixture::new(true);
        fixture
            .connect(TOKEN, TokenKindView::Classic, None)
            .unwrap();
        *fixture.jira.account.lock().unwrap() = "account-2";
        let err = message(fixture.replace(ROTATED, TokenKindView::Scoped));
        assert!(err.contains("another Jira account"), "{err}");
        assert_eq!(fixture.stored_token().as_deref(), Some(TOKEN));

        // The same account, now with scopes: the cloud ID is looked up and kept.
        *fixture.jira.account.lock().unwrap() = "account-1";
        fixture.replace(ROTATED, TokenKindView::Scoped).unwrap();
        assert_eq!(fixture.stored_token().as_deref(), Some(ROTATED));
        let connection = fixture.connection().unwrap();
        assert_eq!(connection.auth_kind, JiraAuthKind::Scoped);
        assert_eq!(connection.cloud_id.as_deref(), Some(CLOUD_ID));
    }

    #[test]
    fn a_query_can_be_tried_before_it_is_saved() {
        let mut fixture = Fixture::new(true);
        fixture.connect(TOKEN, TokenKindView::Scoped, None).unwrap();
        let found = fixture
            .run(|db, outside| tickets(db, outside, Some("project = DEMO")))
            .unwrap();
        assert_eq!(
            serde_json::to_value(&found).unwrap(),
            json!({ "complete": true, "tickets": [{
                "key": "DEMO-12", "summary": "Cart total", "issueType": "Bug", "status": null,
                "parentKey": "DEMO-1", "parentSummary": "Checkout" }] })
        );
        assert_eq!(fixture.connection().unwrap().jql, DEFAULT_QUERY);
        let err = message(fixture.run(|db, outside| tickets(db, outside, Some("broken"))));
        assert!(err.contains("did not accept the ticket query"), "{err}");

        fixture
            .run(|db, outside| save_query(db, outside, "  project = DEMO "))
            .unwrap();
        assert_eq!(fixture.connection().unwrap().jql, "project = DEMO");
        let err = message(fixture.run(|db, outside| save_query(db, outside, "  ")));
        assert!(err.contains("empty"), "{err}");
    }

    #[test]
    fn a_missing_token_is_shown_and_removing_still_works() {
        let mut fixture = Fixture::new(true);
        fixture.connect(TOKEN, TokenKindView::Scoped, None).unwrap();
        let name = fixture.connection().unwrap().credential_name;
        fixture.credentials.delete(&name).unwrap();
        let shown = fixture.run(load).unwrap().connection.unwrap();
        assert!(!shown.token_stored);
        let err = message(fixture.run(|db, outside| {
            with_client(db, outside, |api, connection| {
                check_access(api, &connection.jql).map_err(jira_error)
            })
            .map(access_view)
        }));
        assert!(err.contains("Replace token"), "{err}");
        assert!(fixture.run(remove).unwrap().connection.is_none());
        assert!(message(fixture.run(remove)).contains("no longer exists"));
    }

    #[test]
    fn opening_the_panel_deletes_a_leftover_token() {
        let mut fixture = Fixture::new(true);
        let leftover = CredentialName::new(CredentialProvider::Jira, "gone.atlassian.net").unwrap();
        fixture
            .credentials
            .put(&leftover, None, &secret("x".to_owned()).unwrap())
            .unwrap();
        assert!(fixture.run(load).unwrap().connection.is_none());
        assert!(fixture.credentials.list().unwrap().is_empty());
    }

    #[test]
    fn tokens_are_trimmed() {
        assert_eq!(secret(" ATATT \n".to_owned()).unwrap().expose(), "ATATT");
        assert!(secret("   ".to_owned()).is_err());
    }
}
