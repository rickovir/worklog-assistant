//! Claude Code and worklog drafts (ADR-0022): whether Claude Code can be used, and the Log
//! to Jira dialog up to its review step. Nothing here writes to Jira; `posting` does, with
//! the rows that [`Drafting`] holds.
//!
//! A draft goes through [`Drafting`], which holds the one open draft **in memory only**:
//!
//! 1. [`prepare_worklog_draft`] reads the approved entries in one snapshot, closes the
//!    database, fetches the tickets and returns the exact JSON Claude would get.
//! 2. [`draft_with_claude`] sends that same text, named by its id; [`draft_without_claude`]
//!    uses known ticket keys only.
//! 3. [`assign_draft_entries`] puts entries on the ticket you choose.
//!
//! The webview sends ids, ticket keys and comments back, never a date to log, a start or a
//! duration. No database connection is open during a Jira request or a Claude run, and logs
//! hold counts and durations only.

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};
use std::time::Instant;

use chrono::{DateTime, Local, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use tauri::State;
use worklog_correlation::AllocationId;
use worklog_drafting::{
    Claude, ClaudeError, ClaudeInput, ClaudeLogin, ClaudeModel, ClaudePath, ClaudeRuns, DayTotals,
    DevelopmentTitles, Draft, DraftRow, DraftSource, DraftWarning, MAX_COMMENT_CHARS, Plan, Ticket,
    TicketParent, Unmatched, clean_comment,
};
use worklog_exporter::{
    DateRange, EntryOffsets, ExportOptions, document_with_offsets_from_store, v1,
};
use worklog_jira::{JiraError, find_ticket, list_tickets};
use worklog_storage::{
    ClaudeSettings, JiraConnection, JiraConnectionId, JiraEntryMark, JiraWorklogEntry,
    JiraWorklogState, OpenMode, SqliteStore, StoreOptions,
};

use crate::commands::{blocking, gap_threshold, open, parse_date};
use crate::error::CommandError;
use crate::jira::{Outside, jira_error, with_client, with_outside};
use crate::state::AppState;

/// The folder Claude Code runs in, beside the database. Always empty.
const WORK_DIR: &str = "claude-work";

/// Whether Claude Code can be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
enum ClaudeState {
    /// Installed and signed in with your subscription.
    Ready,
    SignedOut,
    /// Signed in with an API key or another provider, which drafting never uses.
    OtherLogin,
    NotInstalled,
    /// Found but not usable, or the path in Settings is wrong.
    Unusable,
}

/// Claude Code as found, and your settings for it.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaudeOverview {
    state: ClaudeState,
    /// What to do, unless it is ready.
    message: Option<String>,
    /// The program in use.
    program: Option<String>,
    version: Option<String>,
    /// `pro`, `max`, …, when reported.
    plan: Option<String>,
    /// The path you set; `None` looks for it.
    path: Option<String>,
    model: String,
    default_model: &'static str,
}

fn claude_error(err: ClaudeError) -> CommandError {
    CommandError::InvalidInput(err.to_string())
}

fn work_dir(db: &Path) -> PathBuf {
    db.with_file_name(WORK_DIR)
}

/// Looks for Claude Code and asks how it is signed in.
fn overview(settings: ClaudeSettings, work_dir: &Path) -> ClaudeOverview {
    let found = settings
        .path
        .as_deref()
        .map(ClaudePath::parse)
        .transpose()
        .and_then(|path| Claude::locate(path.as_ref(), work_dir));
    let login = found.as_ref().map_err(Clone::clone).and_then(Claude::login);
    let (state, plan, error) = match login {
        Ok(ClaudeLogin::Subscription { plan }) => (ClaudeState::Ready, plan, None),
        Ok(ClaudeLogin::SignedOut) => {
            (ClaudeState::SignedOut, None, Some(ClaudeError::NotSignedIn))
        }
        Ok(ClaudeLogin::Other) => (
            ClaudeState::OtherLogin,
            None,
            Some(ClaudeError::NotSubscription),
        ),
        Err(err @ (ClaudeError::NotInstalled | ClaudeError::NpmInstall)) => {
            (ClaudeState::NotInstalled, None, Some(err))
        }
        Err(err) => (ClaudeState::Unusable, None, Some(err)),
    };
    let found = found.ok();
    ClaudeOverview {
        state,
        message: error.map(|err| err.to_string()),
        program: found.as_ref().map(|c| c.path().display().to_string()),
        version: found.map(|c| c.version().to_owned()),
        plan,
        path: settings.path,
        model: settings
            .model
            .unwrap_or_else(|| ClaudeModel::DEFAULT.to_owned()),
        default_model: ClaudeModel::DEFAULT,
    }
}

/// Checks what you entered. Empty means the default.
fn entered(path: &str, model: &str) -> Result<ClaudeSettings, CommandError> {
    let path = match path.trim() {
        "" => None,
        text => {
            let path = ClaudePath::parse(text).map_err(claude_error)?;
            if !path.as_path().is_file() {
                return Err(claude_error(ClaudeError::InvalidPath {
                    reason: "there is no such file",
                }));
            }
            Some(path.as_path().display().to_string())
        }
    };
    let model = match model.trim() {
        "" => None,
        text => Some(ClaudeModel::parse(text).map_err(claude_error)?),
    };
    Ok(ClaudeSettings {
        path,
        model: model
            .filter(|model| *model != ClaudeModel::default())
            .map(|model| model.as_str().to_owned()),
    })
}

fn load(db: &Path) -> Result<ClaudeOverview, CommandError> {
    let settings = open(db)?.claude_settings()?;
    Ok(overview(settings, &work_dir(db)))
}

fn save(db: &Path, path: &str, model: &str) -> Result<ClaudeOverview, CommandError> {
    let settings = entered(path, model)?;
    open(db)?.set_claude_settings(&settings)?;
    Ok(overview(settings, &work_dir(db)))
}

/// Looks for Claude Code now, with its version and whether it is signed in.
#[tauri::command]
pub async fn get_claude_overview(
    state: State<'_, AppState>,
) -> Result<ClaudeOverview, CommandError> {
    let db = state.db_path.clone();
    blocking(move || load(&db)).await
}

/// Saves the path and the model, then looks again. Empty text means the default.
#[tauri::command]
pub async fn set_claude_settings(
    state: State<'_, AppState>,
    path: String,
    model: String,
) -> Result<ClaudeOverview, CommandError> {
    let db = state.db_path.clone();
    blocking(move || save(&db, &path, &model)).await
}

// ----- the draft that is open ----------------------------------------------------------------

/// The one draft of the Log to Jira dialog, in memory only, and the Claude run for it.
#[derive(Default)]
pub struct Drafting {
    runs: ClaudeRuns,
    slot: Mutex<DraftSlot>,
    /// Held while worklogs are posted or checked, one batch at a time.
    posting: Mutex<()>,
    /// Ends the batch before its next worklog.
    stop: AtomicBool,
}

#[derive(Default)]
struct DraftSlot {
    last_id: u64,
    prepared: Option<Prepared>,
}

/// Entries and tickets read once, and what was made of them.
struct Prepared {
    /// Names exactly one text shown to you: the switch gives a new id.
    id: u64,
    source: Arc<DraftSource>,
    origin: Origin,
    /// What was shown, or why it cannot be sent.
    input: Result<Arc<ClaudeInput>, String>,
    draft: Option<Draft>,
    /// Goes up with every new start, so the answer of an earlier one is dropped.
    attempt: u64,
}

/// Names one connection. Its row id alone does not: SQLite gives it again to the
/// connection you add after removing one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DraftConnection {
    id: JiraConnectionId,
    site: String,
    created_at: DateTime<Utc>,
}

impl From<&JiraConnection> for DraftConnection {
    fn from(connection: &JiraConnection) -> Self {
        Self {
            id: connection.id,
            site: connection.site.clone(),
            created_at: connection.created_at,
        }
    }
}

/// What posting checks the draft against.
#[derive(Default)]
struct Origin {
    /// Where the tickets came from; `None` when there was nothing to log.
    connection: Option<DraftConnection>,
    /// Each entry's approval, as it was read.
    approved_at: HashMap<i64, DateTime<Utc>>,
}

/// Rows of the open draft, ready to post.
pub(crate) struct ToPost {
    pub(crate) connection: DraftConnection,
    pub(crate) rows: Vec<RowToPost>,
}

/// A row with the comment you left it with. Its date, start and time are the draft's own.
pub(crate) struct RowToPost {
    pub(crate) row: DraftRow,
    pub(crate) comment: String,
    pub(crate) entries: Vec<JiraWorklogEntry>,
}

impl fmt::Debug for Drafting {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Drafting").finish_non_exhaustive()
    }
}

impl DraftSlot {
    fn next_id(&mut self) -> u64 {
        self.last_id += 1;
        self.last_id
    }

    fn get(&mut self, id: u64) -> Result<&mut Prepared, CommandError> {
        self.prepared
            .as_mut()
            .filter(|prepared| prepared.id == id)
            .ok_or_else(|| {
                CommandError::InvalidInput(
                    "This draft is no longer open. Get the entries and tickets again.".to_owned(),
                )
            })
    }
}

impl Drafting {
    fn lock(&self) -> MutexGuard<'_, DraftSlot> {
        self.slot.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Keeps `source` as the open draft, in place of any earlier one and its Claude run.
    fn open(&self, source: DraftSource, origin: Origin, titles: DevelopmentTitles) -> InputView {
        let input = input(&source, titles);
        let mut slot = self.lock();
        let id = slot.next_id();
        self.runs.cancel();
        let view = InputView::new(id, &input);
        slot.prepared = Some(Prepared {
            id,
            source: Arc::new(source),
            origin,
            input,
            draft: None,
            attempt: 0,
        });
        view
    }

    /// Writes the input again with or without development titles, under a new id.
    fn set_titles(&self, id: u64, titles: DevelopmentTitles) -> Result<InputView, CommandError> {
        let mut slot = self.lock();
        let source = Arc::clone(&slot.get(id)?.source);
        let new_id = slot.next_id();
        let prepared = slot.get(id)?;
        prepared.id = new_id;
        prepared.input = input(&source, titles);
        prepared.draft = None;
        Ok(InputView::new(new_id, &prepared.input))
    }

    /// Gives `ask` the input shown under `id` and checks the plan it returns. Nothing is
    /// locked while it runs.
    fn with_claude(
        &self,
        id: u64,
        ask: impl FnOnce(&ClaudeRuns, &ClaudeInput) -> Result<Plan, DraftFailure>,
    ) -> Result<DraftOutcome, CommandError> {
        let (source, input, attempt) = {
            let mut slot = self.lock();
            let prepared = slot.get(id)?;
            let input = prepared.input.clone().map_err(CommandError::InvalidInput)?;
            prepared.attempt += 1;
            (Arc::clone(&prepared.source), input, prepared.attempt)
        };
        let plan = match ask(&self.runs, &input) {
            Ok(plan) => plan,
            Err(DraftFailure::Claude(err)) => return Ok(DraftOutcome::failed(&err)),
            Err(DraftFailure::Other(err)) => return Err(err),
        };
        let draft = Draft::from_plan(&source, &plan);
        let mut slot = self.lock();
        match slot.get(id) {
            Ok(prepared) if prepared.attempt == attempt => {
                let view = DraftView::new(&source, &draft);
                prepared.draft = Some(draft);
                Ok(DraftOutcome::Ready { draft: view })
            }
            // Closed, changed or continued by hand in the meantime.
            _ => Ok(DraftOutcome::failed(&ClaudeError::Cancelled)),
        }
    }

    /// The draft from known ticket keys. Ends a Claude run that is still going.
    pub(crate) fn without_claude(&self, id: u64) -> Result<DraftView, CommandError> {
        let mut slot = self.lock();
        let prepared = slot.get(id)?;
        prepared.attempt += 1;
        self.runs.cancel();
        let draft = Draft::without_claude(&prepared.source);
        let view = DraftView::new(&prepared.source, &draft);
        prepared.draft = Some(draft);
        Ok(view)
    }

    pub(crate) fn assign(
        &self,
        id: u64,
        entry_ids: &[i64],
        ticket_key: &str,
        comments: &[RowComment],
    ) -> Result<DraftView, CommandError> {
        let mut slot = self.lock();
        let prepared = slot.get(id)?;
        let mut draft = prepared
            .draft
            .clone()
            .ok_or_else(|| CommandError::InvalidInput("There is no draft yet.".to_owned()))?;
        for edited in comments {
            let comment = edited.checked()?;
            if let Some(row) = draft.rows.iter_mut().find(|row| edited.names(row)) {
                row.comment = comment;
            }
        }
        draft
            .assign(&prepared.source, entry_ids, ticket_key)
            .map_err(|err| CommandError::InvalidInput(err.to_string()))?;
        let view = DraftView::new(&prepared.source, &draft);
        prepared.draft = Some(draft);
        Ok(view)
    }

    /// The chosen rows of the draft open under `id`. `chosen` names them and brings the
    /// comments; everything else comes from the draft.
    pub(crate) fn to_post(&self, id: u64, chosen: &[RowComment]) -> Result<ToPost, CommandError> {
        let refuse = |message: &str| Err(CommandError::InvalidInput(message.to_owned()));
        let mut slot = self.lock();
        let prepared = slot.get(id)?;
        let (Some(draft), Some(connection)) = (&prepared.draft, prepared.origin.connection.clone())
        else {
            return refuse("There is no draft yet.");
        };
        if chosen.is_empty() {
            return refuse("Choose at least one worklog.");
        }
        let mut rows: Vec<RowToPost> = Vec::with_capacity(chosen.len());
        for wanted in chosen {
            let Some(row) = draft.rows.iter().find(|row| wanted.names(row)) else {
                return refuse("This worklog is not part of the draft.");
            };
            if rows.iter().any(|earlier| wanted.names(&earlier.row)) {
                return refuse("A worklog was chosen twice.");
            }
            if !row.can_post() {
                return refuse("A worklog needs at least one minute.");
            }
            let entries = row
                .entry_ids
                .iter()
                .map(|id| {
                    Some(JiraWorklogEntry {
                        id: AllocationId(*id),
                        approved_at: *prepared.origin.approved_at.get(id)?,
                    })
                })
                .collect::<Option<_>>()
                .ok_or_else(|| CommandError::Internal("an entry of the draft is missing".into()))?;
            rows.push(RowToPost {
                row: row.clone(),
                comment: wanted.checked()?,
                entries,
            });
        }
        Ok(ToPost { connection, rows })
    }

    /// Reserves posting, checking and removing until the guard is dropped, so a second click
    /// sends nothing.
    pub(crate) fn start_posting(&self) -> Result<MutexGuard<'_, ()>, CommandError> {
        let guard = match self.posting.try_lock() {
            Ok(guard) => guard,
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(TryLockError::WouldBlock) => {
                return Err(CommandError::InvalidInput(
                    "Worklogs are already being posted, checked or removed.".to_owned(),
                ));
            }
        };
        self.stop.store(false, Ordering::SeqCst);
        Ok(guard)
    }

    /// Whether worklogs are being posted, checked or removed right now.
    pub(crate) fn is_posting(&self) -> bool {
        matches!(self.posting.try_lock(), Err(TryLockError::WouldBlock))
    }

    /// Ends a running batch after the worklog that is being sent.
    pub(crate) fn stop_posting(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    pub(crate) fn is_stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    /// Forgets the draft, and ends a Claude run and a batch of worklogs for it. Another
    /// draft is left alone.
    pub(crate) fn close(&self, id: u64) {
        let mut slot = self.lock();
        if slot.get(id).is_ok() {
            slot.prepared = None;
            self.runs.cancel();
            self.stop_posting();
        }
    }
}

fn input(source: &DraftSource, titles: DevelopmentTitles) -> Result<Arc<ClaudeInput>, String> {
    source
        .claude_input(titles)
        .map(Arc::new)
        .map_err(|err| err.to_string())
}

const fn titles(include: bool) -> DevelopmentTitles {
    if include {
        DevelopmentTitles::Include
    } else {
        DevelopmentTitles::Exclude
    }
}

/// Why there is no plan.
enum DraftFailure {
    Claude(ClaudeError),
    Other(CommandError),
}

impl From<ClaudeError> for DraftFailure {
    fn from(err: ClaudeError) -> Self {
        Self::Claude(err)
    }
}

impl From<CommandError> for DraftFailure {
    fn from(err: CommandError) -> Self {
        Self::Other(err)
    }
}

// ----- what the dialog gets ------------------------------------------------------------------

/// The text for Claude, or why it cannot be sent.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InputView {
    /// Names this text in every later call.
    id: u64,
    /// Exactly what is sent; `None` with a `problem`.
    json: Option<String>,
    /// For example too much for one draft. You can still go on without Claude.
    problem: Option<String>,
    /// Commit and request titles in it.
    development_count: usize,
}

impl InputView {
    fn new(id: u64, input: &Result<Arc<ClaudeInput>, String>) -> Self {
        let shown = input.as_ref().ok();
        Self {
            id,
            json: shown.map(|input| input.json.clone()),
            problem: input.as_ref().err().cloned(),
            development_count: shown.map_or(0, |input| input.development_count),
        }
    }
}

/// An approved entry, to recognise it by.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftEntryView {
    id: i64,
    date: NaiveDate,
    /// Clock time of its start, in its own UTC offset (`09:02`).
    start_time: Option<String>,
    approved_ms: i64,
    added_ms: i64,
    project: Option<String>,
    category: Option<v1::Category>,
    note: Option<String>,
}

/// An approved entry that is logged already, or may be, and so is not part of the draft.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoggedEntryView {
    #[serde(flatten)]
    entry: DraftEntryView,
    ticket_key: String,
    /// `false` while its outcome is unknown: check it first.
    confirmed: bool,
}

/// The entries and tickets of a draft.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreparedView {
    input: InputView,
    entries: Vec<DraftEntryView>,
    /// Approved entries left out because they are logged already.
    logged: Vec<LoggedEntryView>,
    /// Every day of the range, without the logged entries.
    days: Vec<DayTotals>,
    tickets: Vec<Ticket>,
    /// `false` when the saved query matches more tickets than are listed.
    tickets_complete: bool,
    /// Keys that entries name and Jira does not show to your account.
    tickets_not_found: Vec<String>,
}

/// A row of the review step.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftRowView {
    #[serde(flatten)]
    row: DraftRow,
    can_post: bool,
}

/// The review step.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftView {
    rows: Vec<DraftRowView>,
    unmatched: Vec<Unmatched>,
    warnings: Vec<DraftWarning>,
    days: Vec<DayTotals>,
}

impl DraftView {
    fn new(source: &DraftSource, draft: &Draft) -> Self {
        Self {
            rows: draft
                .rows
                .iter()
                .map(|row| DraftRowView {
                    can_post: row.can_post(),
                    row: row.clone(),
                })
                .collect(),
            unmatched: draft.unmatched.clone(),
            warnings: draft.warnings.clone(),
            days: source.day_totals([]),
        }
    }
}

/// How a draft with Claude ended.
#[derive(Serialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum DraftOutcome {
    Ready {
        draft: DraftView,
    },
    Failed {
        reason: FailedReason,
        message: String,
    },
}

/// What the dialog does about a failed draft.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum FailedReason {
    Cancelled,
    Busy,
    UsageLimit,
    /// Claude Code is missing, not signed in or not usable.
    NotReady,
    /// Claude ran and gave no usable plan.
    NoDraft,
}

impl DraftOutcome {
    fn failed(err: &ClaudeError) -> Self {
        Self::Failed {
            reason: match err {
                ClaudeError::Cancelled => FailedReason::Cancelled,
                ClaudeError::Busy => FailedReason::Busy,
                ClaudeError::UsageLimit { .. } => FailedReason::UsageLimit,
                ClaudeError::NoDraft(_) => FailedReason::NoDraft,
                _ => FailedReason::NotReady,
            },
            message: err.to_string(),
        }
    }
}

/// A row and its comment; `date` and `ticket_key` only say which row it is.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RowComment {
    pub(crate) date: NaiveDate,
    pub(crate) ticket_key: String,
    pub(crate) comment: String,
}

impl RowComment {
    fn names(&self, row: &DraftRow) -> bool {
        row.date == self.date && row.ticket_key == self.ticket_key
    }

    /// The comment as plain text of at most [`MAX_COMMENT_CHARS`] characters.
    fn checked(&self) -> Result<String, CommandError> {
        let comment = clean_comment(&self.comment);
        if comment.chars().count() > MAX_COMMENT_CHARS {
            return Err(CommandError::InvalidInput(format!(
                "A comment holds at most {MAX_COMMENT_CHARS} characters."
            )));
        }
        Ok(comment)
    }
}

// ----- entries and tickets -------------------------------------------------------------------

/// The approved entries of `range` with their activity, in one snapshot. The database is
/// closed again on return.
pub(crate) fn read_entries(
    db: &Path,
    range: DateRange,
    options: &ExportOptions,
) -> Result<(v1::ExportDocument, EntryOffsets), CommandError> {
    let days = range.resolve(&Local)?;
    let store = SqliteStore::open(db, OpenMode::ReadOnly, StoreOptions::default())?;
    Ok(document_with_offsets_from_store(
        &store, &days, &Local, options,
    )?)
}

fn approved(document: &v1::ExportDocument) -> impl Iterator<Item = (NaiveDate, &v1::Entry)> {
    document.days.iter().flat_map(|day| {
        let entries = day.entries.iter().flat_map(|entries| &entries.approved);
        entries.map(|entry| (day.date, entry))
    })
}

#[derive(Default)]
struct FetchedTickets {
    connection: Option<DraftConnection>,
    tickets: Vec<Ticket>,
    complete: bool,
    not_found: Vec<String>,
    /// Old key to new key, for tickets that were moved.
    moved: HashMap<String, String>,
}

fn ticket(ticket: worklog_jira::Ticket) -> Ticket {
    Ticket {
        key: ticket.key,
        summary: ticket.summary,
        issue_type: ticket.issue_type,
        status: ticket.status,
        parent: ticket.parent.map(|parent| TicketParent {
            key: parent.key,
            summary: parent.summary,
        }),
    }
}

/// The tickets of the saved query, then those that entries name and the query did not find.
fn fetch_tickets(
    db: &Path,
    outside: &Outside<'_>,
    document: &v1::ExportDocument,
) -> Result<FetchedTickets, CommandError> {
    with_client(db, outside, |api, connection| {
        let list = list_tickets(api, &connection.jql).map_err(jira_error)?;
        let mut fetched = FetchedTickets {
            connection: Some(connection.into()),
            tickets: list.tickets.into_iter().map(ticket).collect(),
            complete: list.complete,
            ..FetchedTickets::default()
        };
        for key in approved(document).flat_map(|(_, entry)| entry.ticket_keys.iter().flatten()) {
            if fetched.tickets.iter().any(|ticket| ticket.key == *key)
                || fetched.moved.contains_key(key)
                || fetched.not_found.contains(key)
            {
                continue;
            }
            match find_ticket(api, key) {
                Ok(found) => {
                    if found.key != *key {
                        fetched.moved.insert(key.clone(), found.key.clone());
                    }
                    if fetched.tickets.iter().all(|ticket| ticket.key != found.key) {
                        fetched.tickets.push(ticket(found));
                    }
                }
                // A title can hold text that only looks like a key.
                Err(JiraError::NotFound | JiraError::InvalidTicketKey | JiraError::Forbidden) => {
                    fetched.not_found.push(key.clone());
                }
                Err(err) => return Err(jira_error(err)),
            }
        }
        Ok(fetched)
    })
}

/// Gives entries that name a moved ticket its new key, so the known key still decides.
fn follow_moved(document: &mut v1::ExportDocument, moved: &HashMap<String, String>) {
    for keys in document
        .days
        .iter_mut()
        .filter_map(|day| day.entries.as_mut())
        .flat_map(|entries| &mut entries.approved)
        .filter_map(|entry| entry.ticket_keys.as_mut())
    {
        let mut renamed: Vec<String> = Vec::with_capacity(keys.len());
        for key in keys.drain(..) {
            let key = moved.get(&key).cloned().unwrap_or(key);
            if !renamed.contains(&key) {
                renamed.push(key);
            }
        }
        *keys = renamed;
    }
}

fn entry_views(document: &v1::ExportDocument, offsets: &EntryOffsets) -> Vec<DraftEntryView> {
    let projects: HashMap<i64, &str> = document
        .projects
        .iter()
        .flatten()
        .map(|project| (project.id, project.name.as_str()))
        .collect();
    approved(document)
        .map(|(date, entry)| {
            let start = entry.ranges.iter().map(|range| range.start).min();
            DraftEntryView {
                id: entry.id,
                date,
                start_time: start.zip(offsets.get(&entry.id)).map(|(start, offset)| {
                    let start: DateTime<Utc> = start;
                    start.with_timezone(offset).format("%H:%M").to_string()
                }),
                approved_ms: entry.observed_active_ms
                    + entry.observed_idle_ms
                    + entry.unobserved_ms,
                added_ms: entry.unobserved_ms,
                project: entry
                    .project_id
                    .and_then(|id| projects.get(&id))
                    .map(|&name| name.to_owned()),
                category: entry.category,
                note: entry.note.clone(),
            }
        })
        .collect()
}

/// Takes the entries that are logged already out of `document`, with where they are logged.
/// The database is closed again on return.
fn take_logged(
    db: &Path,
    document: &mut v1::ExportDocument,
    offsets: &EntryOffsets,
) -> Result<Vec<LoggedEntryView>, CommandError> {
    let ids: Vec<AllocationId> = approved(document)
        .map(|(_, entry)| AllocationId(entry.id))
        .collect();
    let marks: HashMap<i64, JiraEntryMark> = open(db)?
        .jira_entry_marks(&ids)?
        .into_iter()
        .map(|mark| (mark.entry.0, mark))
        .collect();
    let logged = entry_views(document, offsets)
        .into_iter()
        .filter_map(|entry| {
            let mark = marks.get(&entry.id)?;
            Some(LoggedEntryView {
                entry,
                ticket_key: mark.issue_key.clone(),
                confirmed: mark.state == JiraWorklogState::Posted,
            })
        })
        .collect();
    for entries in document
        .days
        .iter_mut()
        .filter_map(|day| day.entries.as_mut())
    {
        entries
            .approved
            .retain(|entry| !marks.contains_key(&entry.id));
    }
    Ok(logged)
}

/// Fetches the tickets for `document` and opens the draft. Entries that are logged already
/// are left out, and Jira is not asked when there is nothing to log.
pub(crate) fn prepare(
    db: &Path,
    outside: &Outside<'_>,
    drafting: &Drafting,
    (mut document, offsets): (v1::ExportDocument, EntryOffsets),
    titles: DevelopmentTitles,
) -> Result<PreparedView, CommandError> {
    let started = Instant::now();
    let logged = take_logged(db, &mut document, &offsets)?;
    let fetched = if approved(&document).next().is_some() {
        fetch_tickets(db, outside, &document)?
    } else {
        FetchedTickets {
            complete: true,
            ..FetchedTickets::default()
        }
    };
    follow_moved(&mut document, &fetched.moved);
    let entries = entry_views(&document, &offsets);
    let source = DraftSource::new(&document, &offsets, fetched.tickets)
        .map_err(|err| CommandError::InvalidInput(err.to_string()))?;
    let origin = Origin {
        connection: fetched.connection,
        approved_at: approved(&document)
            .map(|(_, entry)| (entry.id, entry.approved_at))
            .collect(),
    };
    tracing::info!(
        duration_ms = started.elapsed().as_millis(),
        days = document.days.len(),
        entries = entries.len(),
        logged = logged.len(),
        tickets = source.tickets().len(),
        tickets_not_found = fetched.not_found.len(),
        "prepared a worklog draft"
    );
    Ok(PreparedView {
        entries,
        logged,
        days: source.day_totals([]),
        tickets: source.tickets().to_vec(),
        tickets_complete: fetched.complete,
        tickets_not_found: fetched.not_found,
        input: drafting.open(source, origin, titles),
    })
}

/// Claude Code and the model, from your settings. The database is closed on return.
fn configured_claude(db: &Path) -> Result<(Claude, ClaudeModel), DraftFailure> {
    let settings = open(db)?.claude_settings().map_err(CommandError::from)?;
    let path = settings
        .path
        .as_deref()
        .map(ClaudePath::parse)
        .transpose()?;
    let model = settings
        .model
        .as_deref()
        .map(ClaudeModel::parse)
        .transpose()?
        .unwrap_or_default();
    Ok((Claude::locate(path.as_ref(), &work_dir(db))?, model))
}

/// Reads the approved entries of `startDate..=endDate` (at most 31 days) and fetches your
/// tickets. Returns the exact JSON Claude would get; sends it nowhere.
#[tauri::command]
pub async fn prepare_worklog_draft(
    state: State<'_, AppState>,
    start_date: String,
    end_date: String,
    include_titles: bool,
) -> Result<PreparedView, CommandError> {
    let range = DateRange::new(parse_date(&start_date)?, parse_date(&end_date)?)?;
    let options = ExportOptions {
        time_zone_name: iana_time_zone::get_timezone().ok(),
        gap_threshold: gap_threshold(&state)?,
        generated_at: Utc::now(),
        generator_version: env!("CARGO_PKG_VERSION").to_owned(),
    };
    let (db, drafting) = (state.db_path.clone(), Arc::clone(&state.drafting));
    blocking(move || {
        let read = read_entries(&db, range, &options)?;
        with_outside(|outside| prepare(&db, outside, &drafting, read, titles(include_titles)))
    })
    .await
}

/// Puts development titles in the text for Claude, or takes them out. Returns the new text.
#[tauri::command]
pub async fn set_draft_titles(
    state: State<'_, AppState>,
    id: u64,
    include_titles: bool,
) -> Result<InputView, CommandError> {
    let drafting = Arc::clone(&state.drafting);
    blocking(move || drafting.set_titles(id, titles(include_titles))).await
}

/// Sends the text shown under `id` to Claude and waits for its answer, for up to two
/// minutes. One at a time, never retried.
#[tauri::command]
pub async fn draft_with_claude(
    state: State<'_, AppState>,
    id: u64,
) -> Result<DraftOutcome, CommandError> {
    let (db, drafting) = (state.db_path.clone(), Arc::clone(&state.drafting));
    blocking(move || {
        drafting.with_claude(id, |runs, input| {
            runs.draft_with(|| configured_claude(&db), input)
        })
    })
    .await
}

/// Ends the Claude run. `false` when there is none.
#[tauri::command]
pub async fn cancel_claude_draft(state: State<'_, AppState>) -> Result<bool, CommandError> {
    Ok(state.drafting.runs.cancel())
}

/// Makes the draft from the ticket keys your entries name, without Claude.
#[tauri::command]
pub async fn draft_without_claude(
    state: State<'_, AppState>,
    id: u64,
) -> Result<DraftView, CommandError> {
    let drafting = Arc::clone(&state.drafting);
    blocking(move || drafting.without_claude(id)).await
}

/// Puts entries on a ticket of the list: unmatched ones, or those of a row. `comments` are
/// the ones you edited, so they come along.
#[tauri::command]
pub async fn assign_draft_entries(
    state: State<'_, AppState>,
    id: u64,
    entry_ids: Vec<i64>,
    ticket_key: String,
    comments: Vec<RowComment>,
) -> Result<DraftView, CommandError> {
    let drafting = Arc::clone(&state.drafting);
    blocking(move || drafting.assign(id, &entry_ids, &ticket_key, &comments)).await
}

/// Forgets the draft, and ends the Claude run for it.
#[tauri::command]
pub async fn close_worklog_draft(state: State<'_, AppState>, id: u64) -> Result<(), CommandError> {
    state.drafting.close(id);
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::process::Command;
    use std::time::Duration;

    use chrono::TimeDelta;
    use serde_json::{Value, json};
    use worklog_correlation::ActivityCategory;
    use worklog_credentials::{MemoryCredentialStore, Secret};
    use worklog_drafting::{Confidence, PlanLine, PlanUnmatched};
    use worklog_http::{Auth, HttpClient, HttpError, HttpResponse};
    use worklog_jira::Waiter;
    use worklog_storage::{JiraAuthKind, JiraToken, NewJiraConnection};

    use super::*;

    // Every test sets a path, so none looks for or starts the real Claude Code.

    struct Fixture {
        dir: tempfile::TempDir,
    }

    impl Fixture {
        fn new() -> Self {
            Self {
                dir: tempfile::tempdir().unwrap(),
            }
        }

        fn db(&self) -> PathBuf {
            self.dir.path().join("w.db")
        }

        /// A `claude.exe` that Windows cannot start.
        fn broken_program(&self) -> String {
            let path = self.dir.path().join("claude.exe");
            std::fs::write(&path, "not a program").unwrap();
            path.display().to_string()
        }
    }

    #[test]
    fn settings_are_checked_before_they_are_stored() {
        let fixture = Fixture::new();
        let program = fixture.broken_program();
        for (path, model) in [
            ("claude.exe", "sonnet"),
            (r"C:\no such folder\claude.exe", "sonnet"),
            (r"C:\Windows\System32\cmd.exe", "sonnet"),
            (program.as_str(), "--dangerously-skip-permissions"),
            (program.as_str(), "sonnet --tools default"),
        ] {
            assert!(
                matches!(
                    save(&fixture.db(), path, model),
                    Err(CommandError::InvalidInput(_))
                ),
                "{path} {model}"
            );
        }
        assert_eq!(
            open(&fixture.db()).unwrap().claude_settings().unwrap(),
            ClaudeSettings::default()
        );
    }

    #[test]
    fn a_program_that_cannot_start_is_shown_with_its_settings() {
        let fixture = Fixture::new();
        let program = fixture.broken_program();
        save(&fixture.db(), &format!(" \"{program}\" "), " opus ").unwrap();
        let json = serde_json::to_value(load(&fixture.db()).unwrap()).unwrap();
        assert_eq!(json["state"], "unusable");
        assert!(json["message"].as_str().unwrap().contains("started"));
        assert_eq!(json["path"], program);
        assert_eq!(json["model"], "opus");
        assert_eq!(json["defaultModel"], "sonnet");
        assert_eq!(json["version"], serde_json::Value::Null);

        std::fs::remove_file(&program).unwrap();
        let json = serde_json::to_value(load(&fixture.db()).unwrap()).unwrap();
        assert_eq!(json["state"], "unusable");
        assert!(json["message"].as_str().unwrap().contains("no such file"));
    }

    #[test]
    fn empty_settings_mean_the_defaults() {
        assert_eq!(entered(" ", "").unwrap(), ClaudeSettings::default());
        assert_eq!(entered("", "sonnet").unwrap(), ClaudeSettings::default());
    }

    // ----- drafts ----------------------------------------------------------------------------

    const SEED: &str = "seeded-private-text";
    const TOKEN: &str = "ATATT_DraftingTokenMustNeverAppear";
    const EMAIL: &str = "me@corp.example";

    /// Lists DEMO-12 and DEMO-13. Alone, DEMO-99 is found, OLD-1 is DEMO-12 now, OLD-2 is
    /// MOVED-2 now, OPS-5 makes the server fail and anything else is unknown. Each request
    /// takes the database's write lock to prove nobody holds it.
    #[derive(Debug)]
    struct FakeJira {
        db: PathBuf,
        requests: Mutex<Vec<String>>,
        listed: usize,
    }

    fn issue(key: &str) -> Value {
        json!({ "key": key, "fields": {
            "summary": format!("{SEED} {key}"), "issuetype": { "name": "Bug" },
            "status": { "name": "To Do" },
            "parent": { "key": "DEMO-1", "fields": { "summary": "Checkout" } } } })
    }

    impl HttpClient for FakeJira {
        fn get(
            &self,
            url: &str,
            _: &[(&str, &str)],
            _: Option<Auth<'_>>,
        ) -> Result<HttpResponse, HttpError> {
            let options = StoreOptions {
                busy_timeout: Duration::ZERO,
                max_busy_retries: 0,
                retry_backoff: Duration::ZERO,
            };
            SqliteStore::open(&self.db, OpenMode::ReadWriteMigrate, options)
                .unwrap()
                .set_claude_settings(&ClaudeSettings::default())
                .unwrap();
            let path = url.split('?').next().unwrap();
            let path = path.rsplit("/rest/api/3/").next().unwrap().to_owned();
            self.requests.lock().unwrap().push(path.clone());
            let ok = |body: Value| Ok(HttpResponse::new(200, Vec::new(), body.to_string()));
            let refuse = |status| Ok(HttpResponse::new(status, Vec::new(), SEED.to_owned()));
            match path.as_str() {
                "myself" => ok(json!({ "accountId": "a", "displayName": "Mia" })),
                "search/jql" => {
                    let issues: Vec<Value> = (12..12 + self.listed)
                        .map(|n| issue(&format!("DEMO-{n}")))
                        .collect();
                    ok(json!({ "isLast": true, "issues": issues }))
                }
                "issue/DEMO-99" => ok(issue("DEMO-99")),
                "issue/OLD-1" => ok(issue("DEMO-12")),
                "issue/OLD-2" => ok(issue("MOVED-2")),
                "issue/OPS-5" => refuse(500),
                _ => refuse(404),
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

    const DAY: &str = "2026-12-07";

    fn day(text: &str) -> NaiveDate {
        text.parse().unwrap()
    }

    fn range(start: &str, end: &str) -> Result<DateRange, CommandError> {
        Ok(DateRange::new(parse_date(start)?, parse_date(end)?)?)
    }

    fn options() -> ExportOptions {
        ExportOptions {
            time_zone_name: None,
            gap_threshold: TimeDelta::minutes(5),
            generated_at: Utc::now(),
            generator_version: "test".to_owned(),
        }
    }

    struct Dialog {
        fixture: Fixture,
        jira: FakeJira,
        credentials: MemoryCredentialStore,
        drafting: Drafting,
    }

    impl Dialog {
        fn new() -> Self {
            let fixture = Fixture::new();
            let mut credentials = MemoryCredentialStore::new();
            let token = Secret::new(TOKEN.to_owned()).unwrap();
            open(&fixture.db())
                .unwrap()
                .add_jira_connection(
                    &mut credentials,
                    &NewJiraConnection {
                        site: "demo.atlassian.net",
                        email: EMAIL,
                        jql: "project = DEMO",
                        token: JiraToken {
                            secret: &token,
                            auth_kind: JiraAuthKind::Classic,
                            cloud_id: None,
                            account_id: "a",
                            account_name: "Mia",
                        },
                    },
                    Utc::now(),
                )
                .unwrap();
            Self {
                jira: FakeJira {
                    db: fixture.db(),
                    requests: Mutex::default(),
                    listed: 2,
                },
                fixture,
                credentials,
                drafting: Drafting::default(),
            }
        }

        /// The document of DAY with one approved hour per item, naming those ticket keys.
        fn document(&self, keys: &[&[&str]]) -> (v1::ExportDocument, EntryOffsets) {
            let (mut document, mut offsets) =
                read_entries(&self.fixture.db(), range(DAY, DAY).unwrap(), &options()).unwrap();
            let start: DateTime<Utc> = "2026-12-07T09:02:00Z".parse().unwrap();
            let entries = document.days[0].entries.as_mut().unwrap();
            for (n, keys) in keys.iter().enumerate() {
                let id = i64::try_from(n).unwrap() + 1;
                let start = start + TimeDelta::hours(id - 1);
                offsets.insert(id, chrono::FixedOffset::east_opt(7 * 3600).unwrap());
                let entry = json!({
                    "id": id, "kind": "observed", "origin": "manual", "projectId": null,
                    "category": "development", "note": format!("{SEED} note {id}"),
                    "approvedAt": start, "observedActiveMs": 3_600_000, "observedIdleMs": 0,
                    "unobservedMs": 0, "evidence": {}, "activityIds": [], "ticketKeys": keys,
                    "changes": [], "ranges": [{
                        "type": "activity", "sessionId": 1, "start": start,
                        "end": start + TimeDelta::hours(1), "durationMs": 3_600_000 }],
                });
                entries
                    .approved
                    .push(serde_json::from_value(entry).unwrap());
            }
            (document, offsets)
        }

        fn prepare(
            &mut self,
            read: (v1::ExportDocument, EntryOffsets),
        ) -> Result<PreparedView, CommandError> {
            prepare(
                &self.fixture.db(),
                &Outside {
                    writer: &crate::jira::NoWrites,
                    http: &self.jira,
                    waiter: &NoWait,
                    credentials: &mut self.credentials,
                },
                &self.drafting,
                read,
                DevelopmentTitles::Exclude,
            )
        }

        fn prepared(&mut self, keys: &[&[&str]]) -> PreparedView {
            let read = self.document(keys);
            self.prepare(read).unwrap()
        }

        fn requests(&self) -> Vec<String> {
            std::mem::take(&mut self.jira.requests.lock().unwrap())
        }
    }

    fn plan(lines: &[(&[i64], &str)], unmatched: &[i64]) -> Plan {
        Plan {
            lines: lines
                .iter()
                .map(|(ids, key)| PlanLine {
                    entry_ids: ids.to_vec(),
                    ticket_key: (*key).to_owned(),
                    comment: format!("{SEED} from Claude"),
                    confidence: Confidence::Low,
                    reason: SEED.to_owned(),
                })
                .collect(),
            unmatched: unmatched
                .iter()
                .map(|&entry_id| PlanUnmatched {
                    entry_id,
                    reason: SEED.to_owned(),
                })
                .collect(),
        }
    }

    fn json_of(value: impl Serialize) -> Value {
        serde_json::to_value(value).unwrap()
    }

    fn message<T>(result: Result<T, CommandError>) -> String {
        match result {
            Ok(_) => panic!("expected an error"),
            Err(err) => err.to_string(),
        }
    }

    #[test]
    fn a_range_is_at_most_31_days_and_not_reversed() {
        assert!(range("2026-12-01", "2026-12-31").is_ok());
        for (start, end) in [
            ("2026-12-01", "2027-01-01"),
            ("2026-12-02", "2026-12-01"),
            ("2026-12-02", "soon"),
        ] {
            assert!(
                matches!(range(start, end), Err(CommandError::InvalidInput(_))),
                "{start} {end}"
            );
        }
    }

    #[test]
    fn only_approved_entries_of_the_range_are_read_and_drafts_are_counted() {
        let mut dialog = Dialog::new();
        let mut store = open(&dialog.fixture.db()).unwrap();
        let mut add = |date: &str, hour: u32, approve: bool| {
            let bounds = worklog_core::local_day_bounds(day(date), &Local).unwrap();
            let offset = day(date)
                .and_hms_opt(hour, 0, 0)
                .unwrap()
                .and_local_timezone(Local)
                .unwrap();
            let start = offset.with_timezone(&Utc);
            let now = "2026-12-18T00:00:00Z".parse().unwrap();
            let id = store
                .add_unobserved_time(
                    &worklog_storage::ReviewDay {
                        day: bounds,
                        time_zone: "Test/Zone".into(),
                        utc_offset_minutes: offset.offset().local_minus_utc() / 60,
                        gap_threshold: TimeDelta::minutes(5),
                        live: None,
                        now,
                    },
                    worklog_correlation::UnobservedRange {
                        start,
                        end: start + TimeDelta::minutes(30),
                    },
                    &worklog_storage::EntryFields {
                        project: None,
                        category: Some(ActivityCategory::PlanningCoordination),
                        note: Some("Call".into()),
                    },
                )
                .unwrap();
            if approve {
                store.approve_allocations(&[id], now).unwrap();
            }
        };
        add("2026-12-06", 9, true);
        add(DAY, 9, true);
        add(DAY, 11, false);
        add("2026-12-08", 14, true);
        drop(store);
        let read = read_entries(
            &dialog.fixture.db(),
            range(DAY, "2026-12-08").unwrap(),
            &options(),
        )
        .unwrap();
        let view = json_of(dialog.prepare(read).unwrap());
        let entries = view["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0]["startTime"], "09:00");
        assert_eq!(entries[1]["startTime"], "14:00");
        assert_eq!(entries[1]["date"], "2026-12-08");
        assert_eq!(entries[0]["addedMs"], 1_800_000);
        assert_eq!(entries[0]["category"], "planning_coordination");
        assert_eq!(view["days"][0]["draftCount"], 1);
        assert_eq!(view["days"][1]["draftCount"], 0);
        assert_eq!(view["days"][0]["approvedMs"], 1_800_000);
    }

    #[test]
    fn without_approved_entries_jira_is_not_asked() {
        let mut dialog = Dialog::new();
        let view = dialog.prepared(&[]);
        assert!(view.entries.is_empty() && view.tickets.is_empty() && view.tickets_complete);
        assert!(dialog.requests().is_empty());
    }

    #[test]
    fn missing_tickets_are_fetched_once_and_a_moved_one_keeps_deciding() {
        let mut dialog = Dialog::new();
        let view = dialog.prepared(&[
            &["DEMO-12"],
            &["DEMO-99"],
            &["DEMO-99", "NOPE-1"],
            &["OLD-1"],
            &["OLD-2"],
            &["NOPE-1"],
        ]);
        assert_eq!(
            dialog.requests(),
            [
                "myself",
                "search/jql",
                "issue/DEMO-99",
                "issue/NOPE-1",
                "issue/OLD-1",
                "issue/OLD-2"
            ]
        );
        let keys: Vec<&str> = view.tickets.iter().map(|t| t.key.as_str()).collect();
        assert_eq!(keys, ["DEMO-12", "DEMO-13", "DEMO-99", "MOVED-2"]);
        assert_eq!(view.tickets_not_found, ["NOPE-1"]);
        let parent = view.tickets[2].parent.as_ref().unwrap();
        assert_eq!(parent.summary, "Checkout");
        let sent: Value = serde_json::from_str(view.input.json.as_ref().unwrap()).unwrap();
        assert_eq!(sent["entries"][3]["ticketKeys"], json!(["DEMO-12"]));

        let draft = json_of(dialog.drafting.without_claude(view.input.id).unwrap());
        let rows: Vec<(&str, &Value)> = draft["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| (row["ticketKey"].as_str().unwrap(), &row["entryIds"]))
            .collect();
        assert_eq!(
            rows,
            [
                ("DEMO-12", &json!([1, 4])),
                ("DEMO-99", &json!([2])),
                ("MOVED-2", &json!([5])),
            ]
        );
        assert_eq!(draft["unmatched"][0]["reason"]["code"], "severalKnownKeys");
        assert_eq!(draft["unmatched"][1]["reason"]["code"], "knownKeyNotListed");
    }

    #[test]
    fn other_jira_errors_stop_the_draft_and_no_connection_is_said() {
        let mut dialog = Dialog::new();
        let read = dialog.document(&[&["OPS-5"]]);
        let err = message(dialog.prepare(read));
        assert!(err.contains("server error"), "{err}");
        assert!(!err.contains(SEED) && !err.contains(TOKEN), "{err}");
        assert!(dialog.drafting.lock().prepared.is_none());

        let mut store = open(&dialog.fixture.db()).unwrap();
        let id = store.jira_connection().unwrap().unwrap().id;
        store
            .remove_jira_connection(&mut dialog.credentials, id)
            .unwrap();
        drop(store);
        let read = dialog.document(&[&[]]);
        assert!(matches!(
            dialog.prepare(read),
            Err(CommandError::InvalidInput(_))
        ));
    }

    #[test]
    fn claude_gets_exactly_the_text_that_was_shown() {
        let mut dialog = Dialog::new();
        let mut read = dialog.document(&[&["DEMO-12"], &[]]);
        read.0.days[0].activity = Some(vec![
            serde_json::from_value(json!({
                "id": "e1", "kind": "commit", "repositoryId": null,
                "occurredAt": "2026-12-07T09:10:00Z", "action": "committed", "number": null,
                "title": "Round the total once", "state": null, "sourceBranch": "DEMO-12-total",
                "targetBranch": null, "shortSha": null, "linesAdded": null, "linesRemoved": null,
                "ticketKeys": ["DEMO-12"], "projectId": null, "entryIds": [1]
            }))
            .unwrap(),
        ]);
        let first = dialog.prepare(read).unwrap().input;
        let shown = first.json.unwrap();
        assert!(shown.contains(SEED) && !shown.contains("Round the total once"));
        for private in [TOKEN, EMAIL, "atlassian"] {
            assert!(!shown.contains(private), "{private}");
        }

        let second = dialog.drafting.set_titles(first.id, titles(true)).unwrap();
        assert_eq!(second.development_count, 1);
        let shown = second.json.unwrap();
        assert!(shown.contains("Round the total once"));

        // The text shown first is no longer the one that would be sent.
        let outdated = dialog
            .drafting
            .with_claude(first.id, |_, _| panic!("an outdated text was sent"));
        assert!(message(outdated).contains("no longer open"));
        let outcome = dialog.drafting.with_claude(second.id, |_, input| {
            assert_eq!(input.json, shown);
            Ok(plan(&[(&[2], "DEMO-13")], &[]))
        });
        let outcome = json_of(outcome.unwrap());
        assert_eq!(outcome["status"], "ready");
        let rows = &outcome["draft"]["rows"];
        assert_eq!(rows[0]["ticketKey"], "DEMO-12", "the known key");
        assert_eq!(rows[0]["started"], "2026-12-07T16:02:00.000+0700");
        assert_eq!(rows[0]["seconds"], 3600);
        assert_eq!(rows[0]["canPost"], true);
        assert_eq!(rows[1]["confidence"], "low");
    }

    #[test]
    fn too_many_tickets_are_not_sent_but_can_be_used_by_hand() {
        let mut dialog = Dialog::new();
        dialog.jira.listed = worklog_drafting::MAX_TICKETS;
        let view = dialog.prepared(&[&["DEMO-12"], &["OLD-2"]]);
        assert_eq!(view.tickets.len(), worklog_drafting::MAX_TICKETS + 1);
        assert!(view.input.json.is_none());
        assert!(view.input.problem.unwrap().contains("201 tickets"));
        let refused = dialog
            .drafting
            .with_claude(view.input.id, |_, _| panic!("sent"));
        assert!(message(refused).contains("201 tickets"));
        let draft = dialog.drafting.without_claude(view.input.id).unwrap();
        assert_eq!(draft.rows.len(), 2);
    }

    #[test]
    fn choosing_a_ticket_keeps_edited_comments_and_the_times_from_the_entries() {
        let mut dialog = Dialog::new();
        let id = dialog.prepared(&[&["DEMO-12"], &[], &["DEMO-13"]]).input.id;
        let drafting = &dialog.drafting;
        let edited = |key: &str, comment: &str| RowComment {
            date: day(DAY),
            ticket_key: key.to_owned(),
            comment: comment.to_owned(),
        };
        assert!(message(drafting.assign(id, &[2], "DEMO-12", &[])).contains("no draft yet"));
        drafting.without_claude(id).unwrap();
        let view = drafting
            .assign(id, &[2], "DEMO-13", &[edited("DEMO-12", " Mine\u{202e} ")])
            .unwrap();
        assert!(view.unmatched.is_empty());
        assert_eq!(view.rows[0].row.comment, "Mine");
        assert_eq!(view.rows[1].row.entry_ids, [2, 3]);
        assert_eq!(view.rows[1].row.seconds, 7200);
        assert_eq!(view.rows[1].row.started, "2026-12-07T17:02:00.000+0700");

        let before = json_of(&view);
        for result in [
            drafting.assign(id, &[2], "DEMO-77", &[]),
            drafting.assign(id, &[55], "DEMO-12", &[]),
            drafting.assign(id, &[2], "DEMO-12", &[edited("DEMO-13", &"x".repeat(1001))]),
        ] {
            assert!(matches!(result, Err(CommandError::InvalidInput(_))));
        }
        let after = drafting.assign(id, &[], "DEMO-12", &[]).unwrap();
        assert_eq!(json_of(after), before, "a refused change changes nothing");
    }

    #[test]
    fn a_second_draft_is_refused_and_cancelling_gives_no_draft() {
        let mut dialog = Dialog::new();
        let id = dialog.prepared(&[&[]]).input.id;
        let drafting = &dialog.drafting;
        let none = || -> Result<(Claude, ClaudeModel), DraftFailure> {
            Err(ClaudeError::Cancelled.into())
        };
        let outcome = drafting.with_claude(id, |runs, input| {
            runs.draft_with(
                || {
                    let second = drafting
                        .with_claude(id, |runs, input| runs.draft_with(none, input))
                        .ok();
                    assert_eq!(json_of(second)["reason"], "busy");
                    assert!(drafting.runs.cancel());
                    none()
                },
                input,
            )
        });
        assert_eq!(json_of(outcome.unwrap())["reason"], "cancelled");
        assert!(drafting.lock().get(id).unwrap().draft.is_none());
        assert!(!drafting.runs.cancel(), "nothing is left running");
    }

    #[test]
    fn an_answer_that_comes_too_late_changes_nothing() {
        let mut dialog = Dialog::new();
        let id = dialog.prepared(&[&["DEMO-12"], &[]]).input.id;
        let drafting = &dialog.drafting;
        let outcome = drafting.with_claude(id, |_, _| {
            drafting.without_claude(id).unwrap();
            Ok(plan(&[(&[2], "DEMO-13")], &[]))
        });
        assert_eq!(json_of(outcome.unwrap())["reason"], "cancelled");
        let kept = drafting.assign(id, &[], "DEMO-12", &[]).unwrap();
        assert_eq!(kept.unmatched.len(), 1, "the draft made by hand is kept");

        let outcome = drafting.with_claude(id, |_, _| {
            drafting.close(id);
            Ok(plan(&[], &[]))
        });
        assert_eq!(json_of(outcome.unwrap())["reason"], "cancelled");
        assert!(message(drafting.without_claude(id)).contains("no longer open"));
    }

    #[test]
    fn failures_are_told_apart() {
        for (err, reason) in [
            (ClaudeError::NotSignedIn, "notReady"),
            (ClaudeError::NotInstalled, "notReady"),
            (
                ClaudeError::UsageLimit {
                    message: "You've hit your session limit".to_owned(),
                },
                "usageLimit",
            ),
            (
                ClaudeError::NoDraft(worklog_drafting::NoDraft::Timeout),
                "noDraft",
            ),
        ] {
            let json = json_of(DraftOutcome::failed(&err));
            assert_eq!(json["status"], "failed");
            assert_eq!(json["reason"], reason);
            assert_eq!(json["message"], err.to_string());
        }
    }

    #[derive(Clone, Default)]
    struct Log(Arc<Mutex<Vec<u8>>>);

    impl Write for Log {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// In a process of its own: `tracing` decides once per process whether a message is
    /// wanted.
    #[test]
    fn logs_hold_counts_only() {
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "drafting::tests::logs_of_a_draft", "--ignored"])
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{text}");
        assert!(text.contains("1 passed"), "{text}");
    }

    #[test]
    #[ignore = "run by logs_hold_counts_only"]
    fn logs_of_a_draft() {
        let log = Log::default();
        let writer = log.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish();
        let mut dialog = Dialog::new();
        tracing::subscriber::with_default(subscriber, || {
            let id = dialog.prepared(&[&["DEMO-12"], &["NOPE-1"]]).input.id;
            let drafting = &dialog.drafting;
            let answer = drafting.with_claude(id, |_, _| Ok(plan(&[(&[2], "DEMO-13")], &[])));
            assert!(answer.is_ok());
            drafting.assign(id, &[2], "DEMO-12", &[]).unwrap();
            assert!(drafting.assign(id, &[2], SEED, &[]).is_err());
            let read = dialog.document(&[&["OPS-5"]]);
            assert!(dialog.prepare(read).is_err());
        });
        let log = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
        for expected in [
            "prepared a worklog draft",
            "entries=2",
            "tickets=2",
            "tickets_not_found=1",
        ] {
            assert!(log.contains(expected), "{expected} in {log}");
        }
        let debug = format!("{:?}", dialog.drafting);
        for private in [SEED, TOKEN, EMAIL, "Mia", "project = DEMO"] {
            assert!(
                !log.contains(private) && !debug.contains(private),
                "{private} in {log}"
            );
        }
    }
}
