//! The parts of Jira's JSON the connector reads. Everything else is skipped while parsing
//! and never held.

use serde::Deserialize;

/// `GET /_edge/tenant_info`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TenantInfo {
    pub cloud_id: String,
}

/// `GET /rest/api/3/myself`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Myself {
    pub account_id: String,
    #[serde(default)]
    pub display_name: Option<String>,
}

/// `GET /rest/api/3/configuration`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Configuration {
    /// Deprecated by Jira, but still documented.
    #[serde(default)]
    pub time_tracking_enabled: Option<bool>,
    /// Sent only while time tracking is on.
    #[serde(default)]
    pub time_tracking_configuration: Option<serde::de::IgnoredAny>,
}

/// `GET /rest/api/3/search/jql`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchPage {
    pub issues: Vec<Issue>,
    /// Absent on the last page.
    #[serde(default)]
    pub next_page_token: Option<String>,
    #[serde(default)]
    pub is_last: Option<bool>,
}

/// An issue, with the fields asked for.
#[derive(Debug, Deserialize)]
pub struct Issue {
    pub key: String,
    #[serde(default)]
    pub fields: Fields,
}

/// Field values. Jira may leave one out when it could not load it.
#[derive(Debug, Default, Deserialize)]
pub struct Fields {
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub status: Option<Named>,
    #[serde(default)]
    pub issuetype: Option<Named>,
    #[serde(default)]
    pub parent: Option<Parent>,
}

/// A status or issue type.
#[derive(Debug, Deserialize)]
pub struct Named {
    pub name: String,
}

/// The parent issue (an epic, or the issue of a subtask).
#[derive(Debug, Deserialize)]
pub struct Parent {
    pub key: String,
    #[serde(default)]
    pub fields: ParentFields,
}

/// The parent's fields.
#[derive(Debug, Default, Deserialize)]
pub struct ParentFields {
    #[serde(default)]
    pub summary: Option<String>,
}

/// `GET /rest/api/3/issue/{key}/worklog`.
#[derive(Debug, Deserialize)]
pub struct WorklogPage {
    pub worklogs: Vec<Worklog>,
    /// Worklogs on all pages.
    pub total: usize,
}

/// A worklog on a ticket. Comments and names are not read.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Worklog {
    pub id: String,
    #[serde(default)]
    pub author: Option<Author>,
    #[serde(default)]
    pub started: Option<String>,
    #[serde(default)]
    pub time_spent_seconds: Option<i64>,
    /// Only with `expand=properties`.
    #[serde(default)]
    pub properties: Vec<Property>,
}

/// Who logged it.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Author {
    #[serde(default)]
    pub account_id: Option<String>,
}

/// A worklog property.
#[derive(Debug, Deserialize)]
pub struct Property {
    pub key: String,
    #[serde(default)]
    pub value: serde_json::Value,
}

/// The answer to a worklog that was added.
#[derive(Debug, Deserialize)]
pub struct Added {
    pub id: String,
}
