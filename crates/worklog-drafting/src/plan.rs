//! Claude's plan, its checks, and the worklog rows (proposal §5).
//!
//! The plan is untrusted input. It can only group entries that were sent, name one of your
//! tickets and write a comment. Whatever it says, every entry ends up in exactly one place:
//! a [`DraftRow`] or the [`Unmatched`] list.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use thiserror::Error;

use crate::input::{DraftSource, EntryFacts, round_to_minutes};
use crate::text::{MAX_COMMENT_CHARS, clean_comment, clean_key, clean_reason, cut, join_distinct};

// ----- the plan as Claude returns it ---------------------------------------------------------

/// How sure Claude is of a match. Lowest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Confidence {
    /// Starts unticked in the review step.
    Low,
    /// Plausible.
    Medium,
    /// Clear.
    High,
}

/// Claude's answer, unchecked. Use it only through [`Draft::from_plan`]. `Debug` shows no
/// text of it, here and in its parts.
#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    /// Entries matched to tickets.
    pub lines: Vec<PlanLine>,
    /// Entries Claude could not match.
    pub unmatched: Vec<PlanUnmatched>,
}

/// Entries Claude puts on one ticket.
#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanLine {
    /// Entry ids.
    pub entry_ids: Vec<i64>,
    /// The ticket.
    pub ticket_key: String,
    /// What was done.
    pub comment: String,
    /// How sure it is.
    pub confidence: Confidence,
    /// Why this ticket.
    pub reason: String,
}

/// An entry Claude could not match.
#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanUnmatched {
    /// The entry.
    pub entry_id: i64,
    /// Why not.
    pub reason: String,
}

impl fmt::Debug for Plan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Plan")
            .field("lines", &self.lines.len())
            .field("unmatched", &self.unmatched.len())
            .finish()
    }
}

impl fmt::Debug for PlanLine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PlanLine")
            .field("entry_ids", &self.entry_ids)
            .field("confidence", &self.confidence)
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for PlanUnmatched {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PlanUnmatched")
            .field("entry_id", &self.entry_id)
            .finish_non_exhaustive()
    }
}

/// The answer does not have the shape of a plan. Says no more: the reason could quote it.
#[derive(Debug, Error)]
#[error("Claude did not return a usable draft")]
pub struct PlanError;

/// Reads the `structured_output` of Claude's answer. Unknown fields are ignored, so a time
/// Claude adds on its own goes nowhere.
///
/// # Errors
/// [`PlanError`] when `value` is not a plan.
pub fn parse_plan(value: Value) -> Result<Plan, PlanError> {
    serde_json::from_value(value).map_err(|_| PlanError)
}

/// The JSON schema of [`Plan`] for `--json-schema`.
#[must_use]
pub fn plan_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "lines": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "entryIds": {
                            "type": "array",
                            "items": { "type": "integer" },
                            "description": "Ids of entries of one date that belong to this ticket"
                        },
                        "ticketKey": {
                            "type": "string",
                            "description": "Key of one of the given tickets"
                        },
                        "comment": {
                            "type": "string",
                            "description": "Plain text, at most 1000 characters"
                        },
                        "confidence": { "type": "string", "enum": ["high", "medium", "low"] },
                        "reason": { "type": "string" }
                    },
                    "required": ["entryIds", "ticketKey", "comment", "confidence", "reason"],
                    "additionalProperties": false
                }
            },
            "unmatched": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "entryId": { "type": "integer" },
                        "reason": { "type": "string" }
                    },
                    "required": ["entryId", "reason"],
                    "additionalProperties": false
                }
            }
        },
        "required": ["lines", "unmatched"],
        "additionalProperties": false
    })
}

// ----- the checked draft ---------------------------------------------------------------------

/// One worklog: one ticket on one day.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftRow {
    /// Local date of its entries.
    pub date: NaiveDate,
    /// One of the tickets of the [`DraftSource`].
    pub ticket_key: String,
    /// Its entries, by start.
    pub entry_ids: Vec<i64>,
    /// Start of the earliest entry in that entry's own UTC offset, as Jira wants it
    /// (`2026-01-05T09:02:00.000+0700`).
    pub started: String,
    /// Time to post: the approved time, rounded once to the nearest minute.
    pub seconds: i64,
    /// Observed active time in it, exact.
    pub active_ms: i64,
    /// Idle time you allocated in it, exact.
    pub idle_ms: i64,
    /// Time you added in it, exact. Show it whenever it is not 0.
    pub added_ms: i64,
    /// Plain text of at most [`MAX_COMMENT_CHARS`] characters.
    pub comment: String,
    /// Claude's lowest confidence in it; `None` when known keys or you chose the ticket.
    pub confidence: Option<Confidence>,
    /// Claude's reason.
    pub reason: Option<String>,
    /// Every entry in it names this ticket, and no other, in its linked work.
    pub known_key: bool,
}

impl DraftRow {
    /// The approved time in it, exact.
    #[must_use]
    pub const fn approved_ms(&self) -> i64 {
        self.active_ms + self.idle_ms + self.added_ms
    }

    /// `false` for a row that rounds to less than one minute: shown, never posted.
    #[must_use]
    pub const fn can_post(&self) -> bool {
        self.seconds >= 60
    }
}

/// Why an entry has no ticket yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "code",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum UnmatchedReason {
    /// Claude found no ticket for it.
    NoMatch {
        /// Claude's words.
        reason: String,
    },
    /// Claude's answer does not mention it.
    Missing,
    /// Claude chose a ticket that is not in the list.
    TicketNotListed {
        /// What it chose.
        ticket_key: String,
    },
    /// Its linked work names one ticket, which is not in the list.
    KnownKeyNotListed {
        /// That ticket.
        ticket_key: String,
    },
    /// Without Claude: its linked work names no ticket.
    NoKnownKey,
    /// Without Claude: its linked work names more than one ticket.
    SeveralKnownKeys {
        /// Those tickets.
        ticket_keys: Vec<String>,
    },
}

/// An entry without a ticket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Unmatched {
    /// The entry.
    pub entry_id: i64,
    /// Why.
    pub reason: UnmatchedReason,
}

/// What the checks changed in Claude's plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "code",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum DraftWarning {
    /// Ids that were never sent were dropped.
    UnknownEntries {
        /// How many different ones.
        count: usize,
    },
    /// Entries named more than once: only the first place counts.
    RepeatedEntries {
        /// The entries.
        entry_ids: Vec<i64>,
    },
    /// Claude chose another ticket than the one the entry's work names; that one is kept.
    KnownKeyWins {
        /// The entry.
        entry_id: i64,
        /// The ticket its work names.
        ticket_key: String,
        /// The ticket Claude chose.
        suggested: String,
    },
    /// The comment was longer than [`MAX_COMMENT_CHARS`] and was cut.
    CommentCut {
        /// The row's date.
        date: NaiveDate,
        /// The row's ticket.
        ticket_key: String,
    },
}

/// Why entries cannot be put on a ticket by hand.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum AssignError {
    /// The ticket is not in the list.
    #[error("{0} is not in your ticket list")]
    UnknownTicket(String),
    /// The entry is not part of this draft.
    #[error("entry {0} is not part of this draft")]
    UnknownEntry(i64),
}

/// The day's approved time beside the time to post (the footer of the review step).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DayTotals {
    /// The local date.
    pub date: NaiveDate,
    /// Approved time of the day, exact.
    pub approved_ms: i64,
    /// Approved time in the given rows that can be posted, exact. Less than `approved_ms`
    /// means an entry is left out.
    pub covered_ms: i64,
    /// Time those rows post, after rounding each.
    pub post_seconds: i64,
    /// Entries still in draft: the day's approved time is incomplete.
    pub draft_count: u32,
}

/// The checked draft: one row per ticket per day, and the entries without a ticket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Draft {
    /// By date, then start, then ticket.
    pub rows: Vec<DraftRow>,
    /// By date and start of the entry.
    pub unmatched: Vec<Unmatched>,
    /// What the checks changed.
    pub warnings: Vec<DraftWarning>,
}

/// Entries going to one ticket, with the text that comes along. May hold several dates.
#[derive(Debug)]
struct Part {
    ticket_key: String,
    entry_ids: Vec<i64>,
    /// `None`: the notes of its entries.
    comment: Option<String>,
    confidence: Option<Confidence>,
    reason: Option<String>,
}

impl Part {
    fn new(ticket_key: &str, entry_ids: Vec<i64>) -> Self {
        Self {
            ticket_key: ticket_key.to_owned(),
            entry_ids,
            comment: None,
            confidence: None,
            reason: None,
        }
    }
}

/// The entries of a [`Part`] on one date.
type DatedPart<'a> = (Vec<&'a EntryFacts>, &'a Part);

/// Where a known key sends an entry.
enum Known<'a> {
    Listed(&'a str),
    NotListed(&'a str),
    No,
}

fn known<'a>(source: &DraftSource, entry: &'a EntryFacts) -> Known<'a> {
    match entry.known_key() {
        Some(key) if source.has_ticket(key) => Known::Listed(key),
        Some(key) => Known::NotListed(key),
        None => Known::No,
    }
}

impl Draft {
    /// Checks `plan` against what was sent and joins it into rows. Entries whose linked
    /// work names exactly one ticket go to that ticket, whatever the plan says.
    #[must_use]
    pub fn from_plan(source: &DraftSource, plan: &Plan) -> Self {
        let mut parts = Vec::new();
        let mut unmatched = Vec::new();
        let mut warnings = Vec::new();
        let mut seen: HashSet<i64> = HashSet::new();
        let mut unknown: HashSet<i64> = HashSet::new();
        let mut repeated: BTreeSet<i64> = BTreeSet::new();
        // The entry, the first time an id that was sent is named.
        let mut claim = |id: i64| {
            let entry = source.entry(id);
            if entry.is_none() {
                unknown.insert(id);
            } else if !seen.insert(id) {
                repeated.insert(id);
                return None;
            }
            entry
        };

        for line in &plan.lines {
            let chosen = line.ticket_key.trim();
            let mut kept = Vec::new();
            for entry in line.entry_ids.iter().filter_map(|&id| claim(id)) {
                if let Some(key) = entry.known_key().filter(|&key| key != chosen) {
                    warnings.push(DraftWarning::KnownKeyWins {
                        entry_id: entry.id,
                        ticket_key: key.to_owned(),
                        suggested: clean_key(chosen),
                    });
                    place_known(source, entry, &mut parts, &mut unmatched);
                } else if source.has_ticket(chosen) {
                    kept.push(entry);
                } else if entry.known_key().is_some() {
                    place_known(source, entry, &mut parts, &mut unmatched);
                } else {
                    unmatched.push(Unmatched {
                        entry_id: entry.id,
                        reason: UnmatchedReason::TicketNotListed {
                            ticket_key: clean_key(chosen),
                        },
                    });
                }
            }
            if kept.is_empty() {
                continue;
            }
            let certain = kept.iter().all(|e| e.known_key().is_some());
            let comment = clean_comment(&line.comment);
            let reason = clean_reason(&line.reason);
            parts.push(Part {
                comment: (!comment.is_empty()).then_some(comment),
                confidence: (!certain).then_some(line.confidence),
                reason: (!reason.is_empty()).then_some(reason),
                ..Part::new(chosen, kept.iter().map(|e| e.id).collect())
            });
        }
        for item in &plan.unmatched {
            if let Some(entry) = claim(item.entry_id)
                && !place_known(source, entry, &mut parts, &mut unmatched)
            {
                unmatched.push(Unmatched {
                    entry_id: entry.id,
                    reason: UnmatchedReason::NoMatch {
                        reason: clean_reason(&item.reason),
                    },
                });
            }
        }
        for entry in source.entries.iter().filter(|e| !seen.contains(&e.id)) {
            if !place_known(source, entry, &mut parts, &mut unmatched) {
                unmatched.push(Unmatched {
                    entry_id: entry.id,
                    reason: UnmatchedReason::Missing,
                });
            }
        }

        if !unknown.is_empty() {
            warnings.push(DraftWarning::UnknownEntries {
                count: unknown.len(),
            });
        }
        if !repeated.is_empty() {
            warnings.push(DraftWarning::RepeatedEntries {
                entry_ids: repeated.into_iter().collect(),
            });
        }
        Self::build(source, parts, unmatched, warnings)
    }

    /// The draft without Claude: entries whose linked work names exactly one listed ticket
    /// are filled in, with your notes as the comment. The rest wait for
    /// [`Self::assign`].
    #[must_use]
    pub fn without_claude(source: &DraftSource) -> Self {
        let mut parts = Vec::new();
        let mut unmatched = Vec::new();
        for entry in &source.entries {
            if !place_known(source, entry, &mut parts, &mut unmatched) {
                unmatched.push(Unmatched {
                    entry_id: entry.id,
                    reason: if entry.ticket_keys.is_empty() {
                        UnmatchedReason::NoKnownKey
                    } else {
                        UnmatchedReason::SeveralKnownKeys {
                            ticket_keys: entry.ticket_keys.clone(),
                        }
                    },
                });
            }
        }
        Self::build(source, parts, unmatched, Vec::new())
    }

    /// Puts entries on the ticket you chose, from the unmatched list or from another row.
    /// Your choice also overrides a known key. A row that moves as a whole takes its
    /// comment along; other entries bring their notes.
    ///
    /// # Errors
    /// [`AssignError`], and then nothing changed.
    pub fn assign(
        &mut self,
        source: &DraftSource,
        entry_ids: &[i64],
        ticket_key: &str,
    ) -> Result<(), AssignError> {
        if !source.has_ticket(ticket_key) {
            return Err(AssignError::UnknownTicket(clean_key(ticket_key)));
        }
        if let Some(&id) = entry_ids.iter().find(|&&id| source.entry(id).is_none()) {
            return Err(AssignError::UnknownEntry(id));
        }
        let mut moving: BTreeSet<i64> = entry_ids.iter().copied().collect();
        let mut parts = Vec::new();
        for row in std::mem::take(&mut self.rows) {
            let (moved, stays): (Vec<i64>, Vec<i64>) =
                row.entry_ids.iter().partition(|id| moving.contains(id));
            let whole = stays.is_empty();
            let same_ticket = row.ticket_key == ticket_key;
            if whole || same_ticket || moved.is_empty() {
                // Staying here, or moving as a whole.
                for id in &row.entry_ids {
                    moving.remove(id);
                }
                let kept = same_ticket || moved.is_empty();
                parts.push(Part {
                    ticket_key: if kept {
                        row.ticket_key
                    } else {
                        ticket_key.to_owned()
                    },
                    entry_ids: row.entry_ids,
                    comment: Some(row.comment),
                    confidence: row.confidence.filter(|_| kept),
                    reason: row.reason.filter(|_| kept),
                });
            } else {
                parts.push(Part {
                    ticket_key: row.ticket_key,
                    entry_ids: stays,
                    comment: Some(row.comment),
                    confidence: row.confidence,
                    reason: row.reason,
                });
            }
        }
        let mut unmatched = std::mem::take(&mut self.unmatched);
        unmatched.retain(|u| !moving.contains(&u.entry_id));
        if !moving.is_empty() {
            parts.push(Part::new(ticket_key, moving.into_iter().collect()));
        }
        let warnings = std::mem::take(&mut self.warnings);
        *self = Self::build(source, parts, unmatched, warnings);
        Ok(())
    }

    /// Splits `parts` by date and joins those of one date and ticket.
    fn build(
        source: &DraftSource,
        parts: Vec<Part>,
        mut unmatched: Vec<Unmatched>,
        mut warnings: Vec<DraftWarning>,
    ) -> Self {
        let mut joined: BTreeMap<(NaiveDate, String), Vec<DatedPart<'_>>> = BTreeMap::new();
        for part in &parts {
            let mut by_date: BTreeMap<NaiveDate, Vec<&EntryFacts>> = BTreeMap::new();
            for entry in part.entry_ids.iter().filter_map(|&id| source.entry(id)) {
                by_date.entry(entry.date).or_default().push(entry);
            }
            for (date, entries) in by_date {
                joined
                    .entry((date, part.ticket_key.clone()))
                    .or_default()
                    .push((entries, part));
            }
        }
        let mut rows: Vec<(_, DraftRow)> = joined
            .into_iter()
            .filter_map(|((date, ticket_key), parts)| row(date, ticket_key, &parts, &mut warnings))
            .collect();
        rows.sort_by(|(a_start, a), (b_start, b)| {
            (a.date, a_start, &a.ticket_key).cmp(&(b.date, b_start, &b.ticket_key))
        });
        unmatched.sort_by_key(|u| source.entry(u.entry_id).map(|e| (e.date, e.start, e.id)));
        Self {
            rows: rows.into_iter().map(|(_, row)| row).collect(),
            unmatched,
            warnings,
        }
    }
}

/// Sends an entry with a known key to its ticket, or to the unmatched list when that ticket
/// is not listed. `false` when it has no single known key.
fn place_known(
    source: &DraftSource,
    entry: &EntryFacts,
    parts: &mut Vec<Part>,
    unmatched: &mut Vec<Unmatched>,
) -> bool {
    match known(source, entry) {
        Known::Listed(key) => parts.push(Part::new(key, vec![entry.id])),
        Known::NotListed(key) => unmatched.push(Unmatched {
            entry_id: entry.id,
            reason: UnmatchedReason::KnownKeyNotListed {
                ticket_key: key.to_owned(),
            },
        }),
        Known::No => return false,
    }
    true
}

/// One row from its parts, with the instant it starts. `None` without entries.
fn row(
    date: NaiveDate,
    ticket_key: String,
    parts: &[DatedPart<'_>],
    warnings: &mut Vec<DraftWarning>,
) -> Option<(chrono::DateTime<chrono::FixedOffset>, DraftRow)> {
    let mut entries: Vec<&EntryFacts> = parts.iter().flat_map(|(e, _)| e).copied().collect();
    entries.sort_by_key(|e| (e.start, e.id));
    let start = entries.first()?.start;
    let sum = |f: fn(&EntryFacts) -> i64| entries.iter().map(|e| f(e)).sum::<i64>();

    let comments: Vec<String> = parts
        .iter()
        .map(|(entries, part)| match &part.comment {
            Some(comment) => comment.clone(),
            None => notes(entries),
        })
        .collect();
    let (comment, was_cut) = cut(
        &join_distinct(comments.iter().map(String::as_str)),
        MAX_COMMENT_CHARS,
    );
    if was_cut {
        let warning = DraftWarning::CommentCut {
            date,
            ticket_key: ticket_key.clone(),
        };
        if !warnings.contains(&warning) {
            warnings.push(warning);
        }
    }
    let reason = clean_reason(&join_distinct(
        parts.iter().filter_map(|(_, p)| p.reason.as_deref()),
    ));

    let row = DraftRow {
        date,
        entry_ids: entries.iter().map(|e| e.id).collect(),
        started: start.format("%Y-%m-%dT%H:%M:%S%.3f%z").to_string(),
        seconds: round_to_minutes(sum(EntryFacts::approved_ms)) * 60,
        active_ms: sum(|e| e.active_ms),
        idle_ms: sum(|e| e.idle_ms),
        added_ms: sum(|e| e.added_ms),
        comment,
        confidence: parts.iter().filter_map(|(_, p)| p.confidence).min(),
        reason: (!reason.is_empty()).then_some(reason),
        known_key: entries.iter().all(|e| e.known_key() == Some(&ticket_key)),
        ticket_key,
    };
    Some((start, row))
}

/// The notes of `entries`, one per line, each once.
fn notes(entries: &[&EntryFacts]) -> String {
    let notes: Vec<String> = entries
        .iter()
        .filter_map(|e| e.note.as_deref())
        .map(clean_comment)
        .collect();
    join_distinct(notes.iter().map(String::as_str))
}

impl DraftSource {
    /// Approved time beside the time `rows` would post, for every day of the range. Pass
    /// the rows that are ticked; rows that cannot be posted count as left out.
    #[must_use]
    pub fn day_totals<'a>(&self, rows: impl IntoIterator<Item = &'a DraftRow>) -> Vec<DayTotals> {
        let mut covered: BTreeMap<NaiveDate, (i64, i64)> = BTreeMap::new();
        for row in rows.into_iter().filter(|r| r.can_post()) {
            let day = covered.entry(row.date).or_default();
            day.0 += row.approved_ms();
            day.1 += row.seconds;
        }
        self.days
            .iter()
            .map(|day| {
                let (covered_ms, post_seconds) =
                    covered.get(&day.date).copied().unwrap_or_default();
                DayTotals {
                    date: day.date,
                    approved_ms: self
                        .entries
                        .iter()
                        .filter(|e| e.date == day.date)
                        .map(EntryFacts::approved_ms)
                        .sum(),
                    covered_ms,
                    post_seconds,
                    draft_count: day.draft_count,
                }
            })
            .collect()
    }
}
