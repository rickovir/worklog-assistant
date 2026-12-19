//! From the export document and your tickets to the JSON for Claude (proposal §4).
//!
//! What may be sent is decided by the private `Wire…` types below and nothing else: the
//! document's window titles, application names, sessions, timeline, repositories and
//! commit ids have no field here, and drafts are only counted in the document.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;

use chrono::{DateTime, FixedOffset, NaiveDate};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use worklog_exporter::{EntryOffsets, v1};

/// Most bytes of JSON sent to Claude.
pub const MAX_INPUT_BYTES: usize = 256 * 1024;
/// Most tickets sent to Claude.
pub const MAX_TICKETS: usize = 200;

/// Evidence kinds that are your own commits and pull or merge requests. A review,
/// approval or comment names a request that may be someone else's.
const OWN_WORK_KINDS: &[&str] = &["commit", "pull_request", "merge_request"];

/// A Jira ticket you can log time on. Deliberately not `worklog-jira`'s type: this crate
/// does not depend on the connector.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Ticket {
    /// `DEMO-12`.
    pub key: String,
    /// Title.
    pub summary: String,
    /// `Task`, `Bug`, …
    pub issue_type: Option<String>,
    /// `In Progress`, …
    pub status: Option<String>,
    /// Its epic, or the ticket a subtask belongs to.
    pub parent: Option<TicketParent>,
}

/// A ticket's parent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TicketParent {
    /// `DEMO-1`.
    pub key: String,
    /// Title.
    pub summary: String,
}

/// The switch **Include development titles** (decision C).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DevelopmentTitles {
    /// No commit or request titles and no branches.
    #[default]
    Exclude,
    /// The titles and source branches of your commits and your pull and merge requests
    /// linked to an entry.
    Include,
}

/// Why a draft cannot start. The messages are for you.
#[derive(Debug, Error)]
pub enum InputError {
    /// The document was not built with `Contents::EntriesAndActivity`.
    #[error("the export document does not hold approved entries with their ticket keys")]
    WrongContents,
    /// An entry without a UTC offset; none is ever guessed.
    #[error("entry {entry_id} has no UTC offset")]
    MissingOffset {
        /// The entry.
        entry_id: i64,
    },
    /// An entry that covers no time range, so it has no start.
    #[error("entry {entry_id} covers no time")]
    NoTime {
        /// The entry.
        entry_id: i64,
    },
    /// More tickets than [`MAX_TICKETS`].
    #[error(
        "there are {found} tickets, and at most {MAX_TICKETS} can be sent to Claude; \
         choose a shorter range or narrow the ticket query"
    )]
    TooManyTickets {
        /// How many there are.
        found: usize,
    },
    /// More JSON than [`MAX_INPUT_BYTES`].
    #[error(
        "the entries and tickets are {} KiB, and at most {} KiB can be sent to Claude; \
         choose a shorter range",
        bytes.div_ceil(1024),
        MAX_INPUT_BYTES / 1024
    )]
    TooLarge {
        /// Size of the JSON.
        bytes: usize,
    },
    /// The JSON could not be written.
    #[error("the input for Claude could not be written: {0}")]
    Json(#[from] serde_json::Error),
}

/// What Claude gets, ready to show and to send. `Debug` shows its size, not its text.
#[derive(Clone, PartialEq, Eq)]
pub struct ClaudeInput {
    /// The exact bytes to send.
    pub json: String,
    /// Entries in it.
    pub entry_count: usize,
    /// Tickets in it.
    pub ticket_count: usize,
    /// Commit and request titles in it: 0 with [`DevelopmentTitles::Exclude`].
    pub development_count: usize,
}

impl fmt::Debug for ClaudeInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClaudeInput")
            .field("bytes", &self.json.len())
            .field("entry_count", &self.entry_count)
            .field("ticket_count", &self.ticket_count)
            .field("development_count", &self.development_count)
            .finish()
    }
}

/// One approved entry, as drafting needs it.
#[derive(Debug, Clone)]
pub(crate) struct EntryFacts {
    pub(crate) id: i64,
    pub(crate) date: NaiveDate,
    /// Its first instant, in its own offset.
    pub(crate) start: DateTime<FixedOffset>,
    pub(crate) active_ms: i64,
    pub(crate) idle_ms: i64,
    pub(crate) added_ms: i64,
    pub(crate) note: Option<String>,
    pub(crate) ticket_keys: Vec<String>,
    kind: v1::EntryKind,
    project: Option<String>,
    category: Option<v1::Category>,
    development: Vec<WireDevelopment>,
}

impl EntryFacts {
    /// All time you approved.
    pub(crate) const fn approved_ms(&self) -> i64 {
        self.active_ms + self.idle_ms + self.added_ms
    }

    /// The ticket key its linked work names, when it names exactly one.
    pub(crate) fn known_key(&self) -> Option<&str> {
        match self.ticket_keys.as_slice() {
            [key] => Some(key),
            _ => None,
        }
    }
}

/// A day of the range.
#[derive(Debug, Clone, Copy)]
pub(crate) struct DayFacts {
    pub(crate) date: NaiveDate,
    pub(crate) draft_count: u32,
}

/// The approved entries and tickets one draft is made from.
#[derive(Debug, Clone)]
pub struct DraftSource {
    pub(crate) days: Vec<DayFacts>,
    /// By day, then start, then id.
    pub(crate) entries: Vec<EntryFacts>,
    by_id: HashMap<i64, usize>,
    tickets: Vec<Ticket>,
    ticket_keys: HashSet<String>,
}

impl DraftSource {
    /// Takes what drafting needs from `document` (schema 1.2), the `offsets` read with it,
    /// and `tickets`. A ticket listed twice counts once.
    ///
    /// # Errors
    /// [`InputError::WrongContents`], [`InputError::MissingOffset`] or
    /// [`InputError::NoTime`].
    pub fn new(
        document: &v1::ExportDocument,
        offsets: &EntryOffsets,
        tickets: Vec<Ticket>,
    ) -> Result<Self, InputError> {
        let projects: HashMap<i64, &str> = document
            .projects
            .iter()
            .flatten()
            .map(|p| (p.id, p.name.as_str()))
            .collect();
        let mut development = development(document);

        let mut days = Vec::with_capacity(document.days.len());
        let mut entries = Vec::new();
        for day in &document.days {
            let day_entries = day.entries.as_ref().ok_or(InputError::WrongContents)?;
            days.push(DayFacts {
                date: day.date,
                draft_count: day_entries.summary.draft_count,
            });
            for entry in &day_entries.approved {
                let entry_id = entry.id;
                let start = entry
                    .ranges
                    .iter()
                    .map(|r| r.start)
                    .min()
                    .ok_or(InputError::NoTime { entry_id })?;
                let offset = offsets
                    .get(&entry_id)
                    .ok_or(InputError::MissingOffset { entry_id })?;
                entries.push(EntryFacts {
                    id: entry_id,
                    date: day.date,
                    start: start.with_timezone(offset),
                    active_ms: entry.observed_active_ms,
                    idle_ms: entry.observed_idle_ms,
                    added_ms: entry.unobserved_ms,
                    note: entry.note.clone(),
                    ticket_keys: entry.ticket_keys.clone().ok_or(InputError::WrongContents)?,
                    kind: entry.kind,
                    project: entry
                        .project_id
                        .and_then(|id| projects.get(&id))
                        .map(|&name| name.to_owned()),
                    category: entry.category,
                    development: development.remove(&entry_id).unwrap_or_default(),
                });
            }
        }
        entries.sort_by_key(|e| (e.date, e.start, e.id));
        let by_id = entries.iter().enumerate().map(|(i, e)| (e.id, i)).collect();

        let mut ticket_keys = HashSet::new();
        let tickets = tickets
            .into_iter()
            .filter(|t| ticket_keys.insert(t.key.clone()))
            .collect();
        Ok(Self {
            days,
            entries,
            by_id,
            tickets,
            ticket_keys,
        })
    }

    /// The tickets, each once, in the order given.
    #[must_use]
    pub fn tickets(&self) -> &[Ticket] {
        &self.tickets
    }

    /// Ids of the approved entries, by day and start.
    pub fn entry_ids(&self) -> impl Iterator<Item = i64> + '_ {
        self.entries.iter().map(|e| e.id)
    }

    pub(crate) fn entry(&self, id: i64) -> Option<&EntryFacts> {
        self.by_id.get(&id).map(|&i| &self.entries[i])
    }

    pub(crate) fn has_ticket(&self, key: &str) -> bool {
        self.ticket_keys.contains(key)
    }

    /// The exact JSON for Claude. Nothing is ever left out to make it fit.
    ///
    /// # Errors
    /// [`InputError::TooManyTickets`] or [`InputError::TooLarge`] over the limits.
    pub fn claude_input(&self, titles: DevelopmentTitles) -> Result<ClaudeInput, InputError> {
        if self.tickets.len() > MAX_TICKETS {
            return Err(InputError::TooManyTickets {
                found: self.tickets.len(),
            });
        }
        let entries: Vec<WireEntry<'_>> = self
            .entries
            .iter()
            .map(|entry| WireEntry::new(entry, titles))
            .collect();
        let development_count = entries
            .iter()
            .filter_map(|e| e.development)
            .map(<[_]>::len)
            .sum();
        let json = serde_json::to_string(&WireInput {
            entries,
            tickets: self.tickets.iter().map(WireTicket::new).collect(),
        })?;
        if json.len() > MAX_INPUT_BYTES {
            return Err(InputError::TooLarge { bytes: json.len() });
        }
        Ok(ClaudeInput {
            json,
            entry_count: self.entries.len(),
            ticket_count: self.tickets.len(),
            development_count,
        })
    }
}

/// `ms` to the nearest minute, half a minute up.
pub(crate) const fn round_to_minutes(ms: i64) -> i64 {
    (ms + 30_000).div_euclid(60_000)
}

/// Your commits and requests per entry, in time order, each title and branch once.
fn development(document: &v1::ExportDocument) -> BTreeMap<i64, Vec<WireDevelopment>> {
    let mut out: BTreeMap<i64, Vec<WireDevelopment>> = BTreeMap::new();
    for event in document
        .days
        .iter()
        .flat_map(|d| d.activity.iter().flatten())
    {
        if !OWN_WORK_KINDS.contains(&event.kind.as_str())
            || (event.title.is_none() && event.source_branch.is_none())
        {
            continue;
        }
        let item = WireDevelopment {
            kind: event.kind.clone(),
            title: event.title.clone(),
            branch: event.source_branch.clone(),
        };
        for id in &event.entry_ids {
            let items = out.entry(*id).or_default();
            if !items.contains(&item) {
                items.push(item.clone());
            }
        }
    }
    out
}

#[derive(Debug, Serialize)]
struct WireInput<'a> {
    entries: Vec<WireEntry<'a>>,
    tickets: Vec<WireTicket<'a>>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct WireEntry<'a> {
    id: i64,
    date: NaiveDate,
    minutes: i64,
    /// `observed`, or `added` for time you added.
    time: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    project: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    category: Option<v1::Category>,
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<&'a str>,
    ticket_keys: &'a [String],
    /// Only with [`DevelopmentTitles::Include`].
    #[serde(skip_serializing_if = "Option::is_none")]
    development: Option<&'a [WireDevelopment]>,
}

impl<'a> WireEntry<'a> {
    fn new(entry: &'a EntryFacts, titles: DevelopmentTitles) -> Self {
        Self {
            id: entry.id,
            date: entry.date,
            minutes: round_to_minutes(entry.approved_ms()),
            time: match entry.kind {
                v1::EntryKind::Observed => "observed",
                v1::EntryKind::Unobserved => "added",
            },
            project: entry.project.as_deref(),
            category: entry.category,
            note: entry.note.as_deref(),
            ticket_keys: &entry.ticket_keys,
            development: match titles {
                DevelopmentTitles::Exclude => None,
                DevelopmentTitles::Include => Some(&entry.development),
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct WireDevelopment {
    kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    branch: Option<String>,
}

#[derive(Debug, Serialize)]
struct WireTicket<'a> {
    key: &'a str,
    summary: &'a str,
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    issue_type: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    parent: Option<WireParent<'a>>,
}

impl<'a> WireTicket<'a> {
    fn new(ticket: &'a Ticket) -> Self {
        Self {
            key: &ticket.key,
            summary: &ticket.summary,
            issue_type: ticket.issue_type.as_deref(),
            status: ticket.status.as_deref(),
            parent: ticket.parent.as_ref().map(|p| WireParent {
                key: &p.key,
                summary: &p.summary,
            }),
        }
    }
}

#[derive(Debug, Serialize)]
struct WireParent<'a> {
    key: &'a str,
    summary: &'a str,
}
