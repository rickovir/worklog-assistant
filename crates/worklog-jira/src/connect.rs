//! Adding a connection: finding the cloud ID, checking the token, and checking each
//! request the app reads with. Only `GET`s.

use worklog_http::{HttpClient, WaitPolicy, Waiter};

use crate::api::{JiraApi, Requester, SCOPE_USER, SCOPE_WORK, parse};
use crate::error::JiraError;
use crate::site::{CloudId, JiraSite, TokenKind};
use crate::tickets::{find_ticket, search, search_path};
use crate::wire;

/// Asks a site for its cloud ID (`GET https://<site>/_edge/tenant_info`), which tokens with
/// scopes need. The request is public and carries **no** token.
///
/// Atlassian documents this address in a support article, not in the REST API reference,
/// so keep the ID once found and let people enter it by hand when this fails.
///
/// # Errors
/// [`JiraError::CloudIdNotFound`] when the site does not exist or answers with something
/// else; network, rate-limit and server errors.
pub fn find_cloud_id(
    http: &dyn HttpClient,
    site: &JiraSite,
    waiter: &dyn Waiter,
    policy: WaitPolicy,
) -> Result<CloudId, JiraError> {
    let url = format!("{}/_edge/tenant_info", site.base_url());
    let response = Requester::new(http, waiter, policy)
        .get(&url, None)
        .map_err(|err| match err {
            JiraError::Http(_) | JiraError::RateLimited { .. } | JiraError::Server { .. } => err,
            _ => JiraError::CloudIdNotFound,
        })?;
    parse::<wire::TenantInfo>(&response, "cloud ID")
        .and_then(|info| CloudId::parse(&info.cloud_id))
        .map_err(|_| JiraError::CloudIdNotFound)
}

/// The account a token belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JiraAccount {
    /// Atlassian account ID.
    pub account_id: String,
    /// The name shown in Jira; empty when Jira does not send one.
    pub display_name: String,
}

/// Signs in with `GET /rest/api/3/myself` and returns the account.
///
/// # Errors
/// [`JiraError::Unauthorized`] for a rejected token, [`JiraError::SiteNotFound`] for a
/// wrong address or cloud ID, other request errors.
pub fn check_account(api: &JiraApi<'_>) -> Result<JiraAccount, JiraError> {
    let me: wire::Myself = match api.get_json("/rest/api/3/myself", SCOPE_USER) {
        Err(JiraError::NotFound) => return Err(JiraError::SiteNotFound),
        result => result?,
    };
    if me.account_id.is_empty() {
        return Err(JiraError::Malformed { what: "account" });
    }
    api.set_signed_in();
    Ok(JiraAccount {
        account_id: me.account_id,
        display_name: me.display_name.unwrap_or_default(),
    })
}

/// Signs in unless this client already has.
///
/// Jira also answers ticket requests without a valid sign-in, so a token it does not
/// accept could give an empty list or "not found" instead of 401. `myself` cannot.
pub(crate) fn ensure_signed_in(api: &JiraApi<'_>) -> Result<(), JiraError> {
    if !api.is_signed_in() {
        check_account(api)?;
    }
    Ok(())
}

/// Whether time tracking is on (`GET /rest/api/3/configuration`). Without it, Jira refuses
/// worklogs.
///
/// # Errors
/// Request errors.
pub fn time_tracking_enabled(api: &JiraApi<'_>) -> Result<bool, JiraError> {
    let config: wire::Configuration = api.get_json("/rest/api/3/configuration", SCOPE_USER)?;
    Ok(config
        .time_tracking_enabled
        .unwrap_or(config.time_tracking_configuration.is_some()))
}

/// One request's answer during an access check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndpointCheck {
    /// The request, as documented (`GET /rest/api/3/search/jql`).
    pub endpoint: &'static str,
    /// What the app uses it for.
    pub purpose: &'static str,
    /// The classic scope a token with scopes needs for it.
    pub scope: &'static str,
    /// Why it failed; `None` when it worked.
    pub error: Option<JiraError>,
}

/// Result of [`check_access`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessReport {
    /// The account the token belongs to.
    pub account: JiraAccount,
    /// Whether time tracking is on; `None` when that could not be read.
    pub time_tracking: Option<bool>,
    /// Each request the app reads with.
    pub endpoints: Vec<EndpointCheck>,
    /// Things you should know or change, in words.
    pub warnings: Vec<String>,
}

/// Makes each request the app reads with once, with `query` for the tickets. Nothing is
/// stored. Whether a worklog could be posted cannot be found out by reading, so the report
/// says nothing about it. `GET /rest/api/3/issue/{key}` is tried with the first ticket
/// found and left out when there is none.
///
/// # Errors
/// [`JiraError::InvalidQuery`]; a failed sign-in; and network or rate-limit errors, which
/// make the check meaningless.
pub fn check_access(api: &JiraApi<'_>, query: &str) -> Result<AccessReport, JiraError> {
    let search_one = search_path(query, 1, None)?;
    let account = check_account(api)?;
    let mut endpoints = vec![EndpointCheck {
        endpoint: "GET /rest/api/3/myself",
        purpose: "who the token belongs to",
        scope: SCOPE_USER,
        error: None,
    }];
    let time_tracking = record(
        &mut endpoints,
        "GET /rest/api/3/configuration",
        "whether time tracking is on",
        SCOPE_USER,
        time_tracking_enabled(api),
    )?;
    let first = record(
        &mut endpoints,
        "GET /rest/api/3/search/jql",
        "your tickets",
        SCOPE_WORK,
        search(api, &search_one),
    )?;
    if let Some(ticket) = first.and_then(|page| page.issues.into_iter().next()) {
        record(
            &mut endpoints,
            "GET /rest/api/3/issue/{key}",
            "a ticket that is not in the list",
            SCOPE_WORK,
            find_ticket(api, &ticket.key),
        )?;
    }

    let mut warnings = Vec::new();
    if api.token_kind() == TokenKind::Classic {
        warnings.push(
            "This token has no scopes: it can do everything your Jira account can. A token \
             with scopes is safer."
                .to_owned(),
        );
    }
    if time_tracking == Some(false) {
        warnings.push(
            "Time tracking is switched off in this Jira, so worklogs cannot be added. A Jira \
             administrator can switch it on."
                .to_owned(),
        );
    }
    Ok(AccessReport {
        account,
        time_tracking,
        endpoints,
        warnings,
    })
}

/// Notes the outcome of one request. Errors that every other request would share end the
/// check instead.
fn record<T>(
    checks: &mut Vec<EndpointCheck>,
    endpoint: &'static str,
    purpose: &'static str,
    scope: &'static str,
    result: Result<T, JiraError>,
) -> Result<Option<T>, JiraError> {
    let (value, error) = match result {
        Ok(value) => (Some(value), None),
        Err(
            err @ (JiraError::Unauthorized | JiraError::RateLimited { .. } | JiraError::Http(_)),
        ) => return Err(err),
        Err(err) => (None, Some(err)),
    };
    checks.push(EndpointCheck {
        endpoint,
        purpose,
        scope,
        error,
    });
    Ok(value)
}
