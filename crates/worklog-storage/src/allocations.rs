//! Your worklog decisions (ADR-0018, Stage 9.4, migration 0009): allocations, their
//! slices and evidence references, and an append-only audit log.
//!
//! Rules SQL cannot enforce are checked here, inside the same write transaction:
//! - a slice lies inside the local day, inside its row, and its session is not active;
//! - slices of draft and approved allocations never overlap for the same row;
//! - unobserved time never overlaps a recorded activity or idle period;
//! - approved allocations cannot be changed until reopened;
//! - every change writes exactly one audit event in the same transaction.
//!
//! Activity, idle, session and evidence rows are only read.

use chrono::{DateTime, NaiveDate, Utc};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::Serialize;
use serde_json::{Value, json};
use thiserror::Error;
use worklog_core::{ActivityId, DayWindow, IdlePeriodId, StoreError};
use worklog_correlation::{
    ActivityCategory, Allocation, AllocationBasis, AllocationId, AllocationOrigin,
    AllocationStatus, ENGINE_VERSION, RowRef, Slice, SliceReading, UnobservedRange,
    split_slices_at, validate_shape,
};
use worklog_evidence::{EvidenceUid, ProjectId};

use crate::connection::{map_err, write};
use crate::convert::{from_millis, to_millis};
use crate::store::SqliteStore;

/// Why a decision could not be stored.
#[derive(Debug, Error)]
pub enum AllocationError {
    /// The allocation does not exist (it may have been deleted meanwhile).
    #[error("the entry no longer exists")]
    NotFound,
    /// Approved allocations are read-only.
    #[error("approved entries cannot be changed; reopen it first")]
    Approved,
    /// The action needs a draft.
    #[error("only draft entries can be {0}")]
    NotDraft(&'static str),
    /// The input is not usable; the text says why.
    #[error("{0}")]
    Invalid(&'static str),
    /// Part of the time is already in another draft or approved allocation.
    #[error("part of this time is already in another entry")]
    Overlap,
    /// Part of the time belongs to the running session.
    #[error("tracking is still running for part of this time; stop it first")]
    SessionActive,
    /// A slice's row no longer exists.
    #[error("part of this time is no longer in the activity log")]
    SourceMissing,
    /// A slice is not inside its row.
    #[error("part of this time is outside its recorded activity")]
    OutsideSource,
    /// A slice or range is outside the local day.
    #[error("the time must be inside {0}")]
    OutsideDay(NaiveDate),
    /// The project does not exist.
    #[error("the project no longer exists")]
    ProjectNotFound,
    /// The project is archived.
    #[error("the project is archived; restore it first")]
    ProjectArchived,
    /// Unobserved time overlaps recorded time.
    #[error("part of this time was recorded; allocate the recorded activity instead")]
    ObservedTime,
    /// Allocations of different days.
    #[error("entries of different days cannot be merged")]
    DifferentDays,
    /// Backend failure.
    #[error(transparent)]
    Store(#[from] StoreError),
}

/// What a new allocation covers.
#[derive(Debug, Clone)]
pub enum AllocationSource {
    /// A suggestion's members, accepted (or rejected) as they were.
    Suggestion {
        /// The suggestion's id.
        suggestion_id: String,
        /// Its members.
        slices: Vec<Slice>,
        /// Its linked events.
        evidence: Vec<EvidenceUid>,
        /// You changed what it suggested (for example chose one of several candidate
        /// projects): the origin is `suggestion_edited`.
        edited: bool,
    },
    /// Time ranges you chose.
    Manual {
        /// The ranges.
        slices: Vec<Slice>,
    },
    /// Time that was not observed.
    Unobserved(UnobservedRange),
}

/// A new decision.
#[derive(Debug, Clone)]
pub struct NewAllocation {
    /// The local day it belongs to.
    pub day: DayWindow,
    /// IANA name of the time zone the day was computed in.
    pub time_zone: String,
    /// UTC offset at the start of the day, in minutes.
    pub utc_offset_minutes: i32,
    /// Project.
    pub project: Option<ProjectId>,
    /// Category.
    pub category: Option<ActivityCategory>,
    /// Note.
    pub note: Option<String>,
    /// What it covers.
    pub source: AllocationSource,
    /// How the slices read now ([`worklog_correlation::SliceReader::basis`]).
    pub basis: AllocationBasis,
}

/// Changes to a draft. `None` leaves a field as it is.
#[derive(Debug, Clone, Default)]
pub struct AllocationEdit {
    /// New project (`Some(None)` removes it).
    pub project: Option<Option<ProjectId>>,
    /// New category (`Some(None)` removes it).
    pub category: Option<Option<ActivityCategory>>,
    /// New note (`Some(None)` removes it).
    pub note: Option<Option<String>>,
}

/// How to split a draft.
#[derive(Debug, Clone)]
pub enum Split {
    /// At a time: slices (or unobserved time) after it move to the new allocation.
    At(DateTime<Utc>),
    /// These slices (exactly as stored) move to the new allocation.
    Slices(Vec<Slice>),
}

/// An audit event.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AllocationEvent {
    /// Row id.
    pub id: i64,
    /// The allocation it is about.
    pub allocation_id: AllocationId,
    /// Other allocations involved (the new one of a split, the merged ones).
    pub related_ids: Vec<AllocationId>,
    /// When.
    pub at: DateTime<Utc>,
    /// `create`, `edit`, `split`, `merge`, `approve`, `reject`, `reopen` or
    /// `delete_draft`.
    pub action: String,
    /// Before (absent for a creation).
    pub before: Option<Value>,
    /// After (absent for a deletion).
    pub after: Option<Value>,
}

fn invalid(what: &str) -> StoreError {
    StoreError::InvalidData(format!("allocations: {what}"))
}

fn kind_of(source: RowRef) -> (&'static str, i64) {
    match source {
        RowRef::Activity(id) => ("activity", id.0),
        RowRef::Idle(id) => ("idle", id.0),
    }
}

fn snapshot(allocation: &Allocation) -> Result<Value, StoreError> {
    serde_json::to_value(allocation).map_err(|e| invalid(&e.to_string()))
}

// ----- reading ------------------------------------------------------------------------

fn load(conn: &Connection, id: AllocationId) -> Result<Option<Allocation>, StoreError> {
    let row = conn
        .query_row(
            "SELECT local_date, time_zone, utc_offset_minutes, project_id, category, note,
                    status, origin, suggestion_id, unobserved_start, unobserved_end, basis,
                    engine_version, created_at, updated_at, approved_at
             FROM allocations WHERE id = ?1",
            [id.0],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i32>(2)?,
                    r.get::<_, Option<i64>>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, Option<String>>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, String>(7)?,
                    r.get::<_, Option<String>>(8)?,
                    r.get::<_, Option<i64>>(9)?,
                    r.get::<_, Option<i64>>(10)?,
                    r.get::<_, String>(11)?,
                    r.get::<_, u32>(12)?,
                    r.get::<_, i64>(13)?,
                    r.get::<_, i64>(14)?,
                    r.get::<_, Option<i64>>(15)?,
                ))
            },
        )
        .optional()
        .map_err(map_err)?;
    let Some((
        date,
        time_zone,
        utc_offset_minutes,
        project,
        category,
        note,
        status,
        origin,
        suggestion_id,
        unobserved_start,
        unobserved_end,
        basis,
        engine_version,
        created_at,
        updated_at,
        approved_at,
    )) = row
    else {
        return Ok(None);
    };
    let time = |ms: i64| from_millis(ms).map_err(map_err);
    let unobserved = match (unobserved_start, unobserved_end) {
        (Some(s), Some(e)) => Some(UnobservedRange {
            start: time(s)?,
            end: time(e)?,
        }),
        _ => None,
    };
    let mut stmt = conn
        .prepare(
            "SELECT source_kind, source_id, start_ms, end_ms FROM allocation_slices
             WHERE allocation_id = ?1 ORDER BY start_ms, source_kind, source_id",
        )
        .map_err(map_err)?;
    let rows = stmt
        .query_map([id.0], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })
        .map_err(map_err)?;
    let mut slices = Vec::new();
    for row in rows {
        let (kind, source, start, end) = row.map_err(map_err)?;
        let source = match kind.as_str() {
            "activity" => RowRef::Activity(ActivityId(source)),
            "idle" => RowRef::Idle(IdlePeriodId(source)),
            _ => return Err(invalid("source_kind")),
        };
        slices.push(Slice {
            source,
            start: time(start)?,
            end: time(end)?,
        });
    }
    let mut stmt = conn
        .prepare(
            "SELECT evidence_uid FROM allocation_evidence WHERE allocation_id = ?1
             ORDER BY evidence_uid",
        )
        .map_err(map_err)?;
    let evidence = stmt
        .query_map([id.0], |r| r.get::<_, String>(0))
        .map_err(map_err)?
        .map(|uid| {
            let uid = uid.map_err(map_err)?;
            serde_json::from_value::<EvidenceUid>(Value::String(uid))
                .map_err(|_| invalid("evidence_uid"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Some(Allocation {
        id,
        local_date: date.parse().map_err(|_| invalid("local_date"))?,
        time_zone,
        utc_offset_minutes,
        project: project.map(ProjectId),
        category: category
            .map(|c| ActivityCategory::parse(&c).ok_or_else(|| invalid("category")))
            .transpose()?,
        note,
        status: AllocationStatus::parse(&status).ok_or_else(|| invalid("status"))?,
        origin: AllocationOrigin::parse(&origin).ok_or_else(|| invalid("origin"))?,
        suggestion_id,
        slices,
        unobserved,
        evidence,
        basis: serde_json::from_str(&basis).map_err(|_| invalid("basis"))?,
        engine_version,
        created_at: time(created_at)?,
        updated_at: time(updated_at)?,
        approved_at: approved_at.map(time).transpose()?,
    }))
}

fn require(conn: &Connection, id: AllocationId) -> Result<Allocation, AllocationError> {
    load(conn, id)?.ok_or(AllocationError::NotFound)
}

// ----- validation ---------------------------------------------------------------------

fn check_project(tx: &Transaction<'_>, project: Option<ProjectId>) -> Result<(), AllocationError> {
    let Some(project) = project else {
        return Ok(());
    };
    let archived: Option<Option<i64>> = tx
        .query_row(
            "SELECT archived_at FROM projects WHERE id = ?1",
            [project.0],
            |r| r.get(0),
        )
        .optional()
        .map_err(map_err)?;
    match archived {
        None => Err(AllocationError::ProjectNotFound),
        Some(Some(_)) => Err(AllocationError::ProjectArchived),
        Some(None) => Ok(()),
    }
}

/// Every slice is in the day, inside an existing row of a finished session, and free of
/// other draft and approved allocations (`except` excluded).
fn check_slices(
    tx: &Transaction<'_>,
    day: Option<&DayWindow>,
    slices: &[Slice],
    except: &[AllocationId],
) -> Result<(), AllocationError> {
    let except = serde_json::to_string(&except.iter().map(|a| a.0).collect::<Vec<_>>())
        .map_err(|e| invalid(&e.to_string()))?;
    for slice in slices {
        if let Some(day) = day
            && (slice.start < day.start || slice.end > day.end)
        {
            return Err(AllocationError::OutsideDay(day.date));
        }
        let sql = match slice.source {
            RowRef::Activity(_) => {
                "SELECT r.started_at, r.ended_at, s.status FROM activities r
                 JOIN tracking_sessions s ON s.id = r.session_id WHERE r.id = ?1"
            }
            RowRef::Idle(_) => {
                "SELECT r.started_at, r.ended_at, s.status FROM idle_periods r
                 JOIN tracking_sessions s ON s.id = r.session_id WHERE r.id = ?1"
            }
        };
        let (kind, id) = kind_of(slice.source);
        let row: Option<(i64, i64, String)> = tx
            .query_row(sql, [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()
            .map_err(map_err)?;
        let Some((started, ended, status)) = row else {
            return Err(AllocationError::SourceMissing);
        };
        if status == "active" {
            return Err(AllocationError::SessionActive);
        }
        let (start, end) = (to_millis(slice.start), to_millis(slice.end));
        if start < started || end > ended {
            return Err(AllocationError::OutsideSource);
        }
        let taken: bool = tx
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM allocation_slices s
                 JOIN allocations a ON a.id = s.allocation_id
                 WHERE a.status != 'rejected'
                   AND a.id NOT IN (SELECT value FROM json_each(?5))
                   AND s.source_kind = ?1 AND s.source_id = ?2
                   AND s.start_ms < ?4 AND s.end_ms > ?3)",
                params![kind, id, start, end, except],
                |r| r.get(0),
            )
            .map_err(map_err)?;
        if taken {
            return Err(AllocationError::Overlap);
        }
    }
    Ok(())
}

fn check_unobserved(
    tx: &Transaction<'_>,
    day: Option<&DayWindow>,
    range: UnobservedRange,
    except: AllocationId,
) -> Result<(), AllocationError> {
    if let Some(day) = day
        && (range.start < day.start || range.end > day.end)
    {
        return Err(AllocationError::OutsideDay(day.date));
    }
    let (start, end) = (to_millis(range.start), to_millis(range.end));
    let observed: bool = tx
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM activities WHERE started_at < ?2 AND ended_at > ?1)
                 OR EXISTS (SELECT 1 FROM idle_periods WHERE started_at < ?2 AND ended_at > ?1)",
            params![start, end],
            |r| r.get(0),
        )
        .map_err(map_err)?;
    if observed {
        return Err(AllocationError::ObservedTime);
    }
    let running: bool = tx
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM tracking_sessions
             WHERE status = 'active' AND started_at < ?1)",
            [end],
            |r| r.get(0),
        )
        .map_err(map_err)?;
    if running {
        return Err(AllocationError::SessionActive);
    }
    let taken: bool = tx
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM allocations
             WHERE status != 'rejected' AND id != ?3
               AND unobserved_start < ?2 AND unobserved_end > ?1)",
            params![start, end, except.0],
            |r| r.get(0),
        )
        .map_err(map_err)?;
    if taken {
        return Err(AllocationError::Overlap);
    }
    Ok(())
}

/// Re-checks a stored allocation against the current rows (before approving or
/// reopening). The day window is not re-checked: it was fixed when created.
fn recheck(tx: &Transaction<'_>, allocation: &Allocation) -> Result<(), AllocationError> {
    match allocation.unobserved {
        Some(range) => check_unobserved(tx, None, range, allocation.id),
        None => check_slices(tx, None, &allocation.slices, &[allocation.id]),
    }
}

// ----- writing ------------------------------------------------------------------------

fn event(
    tx: &Transaction<'_>,
    allocation: AllocationId,
    related: &[AllocationId],
    action: &str,
    before: Option<Value>,
    after: Option<Value>,
    at: DateTime<Utc>,
) -> Result<(), StoreError> {
    let related = serde_json::to_string(&related.iter().map(|a| a.0).collect::<Vec<_>>())
        .map_err(|e| invalid(&e.to_string()))?;
    tx.execute(
        "INSERT INTO allocation_events (allocation_id, related_ids, at, action, before, after)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            allocation.0,
            related,
            to_millis(at),
            action,
            before.map(|v| v.to_string()),
            after.map(|v| v.to_string())
        ],
    )
    .map_err(map_err)?;
    Ok(())
}

/// An id no allocation ever had. `allocations.id` is a plain rowid, which SQLite reuses
/// after the highest row is deleted (a merge or an undo); the audit log keeps every id
/// it named, so a new entry never inherits an old entry's history (Stage 9.6).
fn next_id(tx: &Transaction<'_>) -> Result<AllocationId, StoreError> {
    let max: i64 = tx
        .query_row(
            "SELECT max(coalesce((SELECT max(id) FROM allocations), 0),
                        coalesce((SELECT max(allocation_id) FROM allocation_events), 0),
                        coalesce((SELECT max(j.value) FROM allocation_events e,
                                  json_each(e.related_ids) j), 0))",
            [],
            |r| r.get(0),
        )
        .map_err(map_err)?;
    max.checked_add(1)
        .map(AllocationId)
        .ok_or_else(|| invalid("no allocation id left"))
}

/// Writes an allocation's row, slices and evidence (replacing what was there).
fn store(tx: &Transaction<'_>, a: &Allocation, insert: bool) -> Result<AllocationId, StoreError> {
    let basis = serde_json::to_string(&a.basis).map_err(|e| invalid(&e.to_string()))?;
    let values = params![
        a.local_date.format("%Y-%m-%d").to_string(),
        a.time_zone,
        a.utc_offset_minutes,
        a.project.map(|p| p.0),
        a.category.map(ActivityCategory::as_str),
        a.note,
        a.status.as_str(),
        a.origin.as_str(),
        a.suggestion_id,
        a.unobserved.map(|r| to_millis(r.start)),
        a.unobserved.map(|r| to_millis(r.end)),
        basis,
        a.engine_version,
        to_millis(a.created_at),
        to_millis(a.updated_at),
        a.approved_at.map(to_millis),
    ];
    let id = if insert {
        let id = next_id(tx)?;
        tx.execute(
            "INSERT INTO allocations (local_date, time_zone, utc_offset_minutes, project_id,
                 category, note, status, origin, suggestion_id, unobserved_start,
                 unobserved_end, basis, engine_version, created_at, updated_at, approved_at, id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
            rusqlite::params_from_iter(
                values
                    .iter()
                    .copied()
                    .chain(std::iter::once(&id.0 as &dyn rusqlite::ToSql)),
            ),
        )
        .map_err(map_err)?;
        id
    } else {
        tx.execute(
            "UPDATE allocations SET local_date = ?1, time_zone = ?2, utc_offset_minutes = ?3,
                 project_id = ?4, category = ?5, note = ?6, status = ?7, origin = ?8,
                 suggestion_id = ?9, unobserved_start = ?10, unobserved_end = ?11, basis = ?12,
                 engine_version = ?13, created_at = ?14, updated_at = ?15, approved_at = ?16
             WHERE id = ?17",
            rusqlite::params_from_iter(
                values
                    .iter()
                    .copied()
                    .chain(std::iter::once(&a.id.0 as &dyn rusqlite::ToSql)),
            ),
        )
        .map_err(map_err)?;
        tx.execute(
            "DELETE FROM allocation_slices WHERE allocation_id = ?1",
            [a.id.0],
        )
        .map_err(map_err)?;
        tx.execute(
            "DELETE FROM allocation_evidence WHERE allocation_id = ?1",
            [a.id.0],
        )
        .map_err(map_err)?;
        a.id
    };
    for slice in &a.slices {
        let (kind, source) = kind_of(slice.source);
        tx.execute(
            "INSERT INTO allocation_slices (allocation_id, source_kind, source_id, start_ms, end_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id.0, kind, source, to_millis(slice.start), to_millis(slice.end)],
        )
        .map_err(map_err)?;
    }
    for uid in &a.evidence {
        tx.execute(
            "INSERT OR IGNORE INTO allocation_evidence (allocation_id, evidence_uid) VALUES (?1, ?2)",
            params![id.0, uid.as_str()],
        )
        .map_err(map_err)?;
    }
    Ok(id)
}

/// Runs `op` in one write transaction. A rule violation rolls back everything `op`
/// wrote before it (an approval of several entries is all or nothing).
fn allocation_write<T>(
    store: &mut SqliteStore,
    mut op: impl FnMut(&Transaction<'_>) -> Result<T, AllocationError>,
) -> Result<T, AllocationError> {
    let options = store.options;
    let mut refused = None;
    let result = write(&mut store.conn, options, |tx| match op(tx) {
        Ok(value) => Ok(value),
        Err(AllocationError::Store(err)) => Err(err),
        Err(other) => {
            refused = Some(other);
            // Dropping the transaction without committing rolls it back.
            Err(StoreError::InvalidData("allocation refused".into()))
        }
    });
    match (result, refused) {
        (_, Some(reason)) => Err(reason),
        (Ok(value), None) => Ok(value),
        (Err(err), None) => Err(err.into()),
    }
}

/// [`SqliteStore::allocations_touching`] on `conn`, without a transaction of its own.
pub(crate) fn allocations_touching_in(
    conn: &Connection,
    day: &DayWindow,
) -> Result<Vec<Allocation>, StoreError> {
    let (start, end) = (to_millis(day.start), to_millis(day.end));
    let mut stmt = conn
        .prepare_cached(
            "SELECT id FROM allocations
             WHERE local_date = ?1
                OR id IN (SELECT allocation_id FROM allocation_slices
                          WHERE start_ms < ?3 AND end_ms > ?2)
                OR (unobserved_start < ?3 AND unobserved_end > ?2)
             ORDER BY id",
        )
        .map_err(map_err)?;
    let ids = stmt
        .query_map(
            params![day.date.format("%Y-%m-%d").to_string(), start, end],
            |r| r.get::<_, i64>(0),
        )
        .map_err(map_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(map_err)?;
    load_all(conn, ids)
}

/// Allocations whose `local_date` is in `[first, last]`, any status, by date and id, on
/// `conn` without a transaction of its own.
pub(crate) fn allocations_dated_in(
    conn: &Connection,
    first: NaiveDate,
    last: NaiveDate,
) -> Result<Vec<Allocation>, StoreError> {
    let mut stmt = conn
        .prepare_cached(
            "SELECT id FROM allocations WHERE local_date >= ?1 AND local_date <= ?2
             ORDER BY local_date, id",
        )
        .map_err(map_err)?;
    let ids = stmt
        .query_map(
            params![
                first.format("%Y-%m-%d").to_string(),
                last.format("%Y-%m-%d").to_string()
            ],
            |r| r.get::<_, i64>(0),
        )
        .map_err(map_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(map_err)?;
    load_all(conn, ids)
}

fn load_all(conn: &Connection, ids: Vec<i64>) -> Result<Vec<Allocation>, StoreError> {
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        if let Some(a) = load(conn, AllocationId(id))? {
            out.push(a);
        }
    }
    Ok(out)
}

/// The evidence of a part: the stored references its slices' readings still link.
fn evidence_for(all: &[EvidenceUid], basis: &AllocationBasis) -> Vec<EvidenceUid> {
    all.iter()
        .filter(|uid| {
            basis.slices.iter().any(|b| match &b.reading {
                SliceReading::Activity { evidence, .. } => evidence.contains(uid),
                _ => false,
            })
        })
        .cloned()
        .collect()
}

impl SqliteStore {
    /// One allocation.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure or invalid stored data.
    pub fn allocation(&self, id: AllocationId) -> Result<Option<Allocation>, StoreError> {
        load(&self.conn, id)
    }

    /// Allocations of `date`, or touching `[start, end)` through a slice or unobserved
    /// time (after a time-zone change), in id order.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure or invalid stored data.
    pub fn allocations_touching(&self, day: &DayWindow) -> Result<Vec<Allocation>, StoreError> {
        allocations_touching_in(&self.conn, day)
    }

    /// Allocations of a project (any status).
    ///
    /// # Errors
    /// [`StoreError`] on backend failure.
    pub fn project_allocation_count(&self, project: ProjectId) -> Result<usize, StoreError> {
        let n: i64 = self
            .conn
            .query_row(
                "SELECT count(*) FROM allocations WHERE project_id = ?1",
                [project.0],
                |r| r.get(0),
            )
            .map_err(map_err)?;
        usize::try_from(n).map_err(|_| invalid("count"))
    }

    /// The audit history of an allocation, oldest first: its own events and those that
    /// name it as related (the split that created it, the merge that absorbed it).
    ///
    /// # Errors
    /// [`StoreError`] on backend failure or invalid stored data.
    pub fn allocation_history(&self, id: AllocationId) -> Result<Vec<AllocationEvent>, StoreError> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, allocation_id, related_ids, at, action, before, after
                 FROM allocation_events
                 WHERE allocation_id = ?1
                    OR EXISTS (SELECT 1 FROM json_each(related_ids) WHERE value = ?1)
                 ORDER BY id",
            )
            .map_err(map_err)?;
        let rows = stmt
            .query_map([id.0], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, Option<String>>(5)?,
                    r.get::<_, Option<String>>(6)?,
                ))
            })
            .map_err(map_err)?;
        let parse = |text: Option<String>| -> Result<Option<Value>, StoreError> {
            text.map(|t| serde_json::from_str(&t).map_err(|_| invalid("event json")))
                .transpose()
        };
        let mut out = Vec::new();
        for row in rows {
            let (event_id, allocation, related, at, action, before, after) =
                row.map_err(map_err)?;
            let related: Vec<i64> =
                serde_json::from_str(&related).map_err(|_| invalid("related_ids"))?;
            out.push(AllocationEvent {
                id: event_id,
                allocation_id: AllocationId(allocation),
                related_ids: related.into_iter().map(AllocationId).collect(),
                at: from_millis(at).map_err(map_err)?,
                action,
                before: parse(before)?,
                after: parse(after)?,
            });
        }
        Ok(out)
    }

    /// Creates a draft.
    ///
    /// # Errors
    /// [`AllocationError`] when a rule is broken; backend failures.
    pub fn create_allocation(
        &mut self,
        new: &NewAllocation,
        at: DateTime<Utc>,
    ) -> Result<AllocationId, AllocationError> {
        self.insert_allocation(new, AllocationStatus::Draft, at)
    }

    /// Rejects a suggestion: stores it as rejected, so it is marked as such while it is
    /// suggested again with the same members. Its time stays unallocated.
    ///
    /// # Errors
    /// [`AllocationError::Invalid`] unless `new` comes from a suggestion; other rule
    /// violations; backend failures.
    pub fn reject_suggestion(
        &mut self,
        new: &NewAllocation,
        at: DateTime<Utc>,
    ) -> Result<AllocationId, AllocationError> {
        if !matches!(new.source, AllocationSource::Suggestion { .. }) {
            return Err(AllocationError::Invalid(
                "only a suggestion can be rejected this way",
            ));
        }
        self.insert_allocation(new, AllocationStatus::Rejected, at)
    }

    fn insert_allocation(
        &mut self,
        new: &NewAllocation,
        status: AllocationStatus,
        at: DateTime<Utc>,
    ) -> Result<AllocationId, AllocationError> {
        let (origin, suggestion_id, slices, evidence, unobserved) = match &new.source {
            AllocationSource::Suggestion {
                suggestion_id,
                slices,
                evidence,
                edited,
            } => {
                if suggestion_id.len() != 64 {
                    return Err(AllocationError::Invalid("not a suggestion id"));
                }
                (
                    if *edited {
                        AllocationOrigin::SuggestionEdited
                    } else {
                        AllocationOrigin::Suggestion
                    },
                    Some(suggestion_id.clone()),
                    slices.clone(),
                    evidence.clone(),
                    None,
                )
            }
            AllocationSource::Manual { slices } => (
                AllocationOrigin::Manual,
                None,
                slices.clone(),
                Vec::new(),
                None,
            ),
            AllocationSource::Unobserved(range) => (
                AllocationOrigin::UnobservedManual,
                None,
                Vec::new(),
                Vec::new(),
                Some(*range),
            ),
        };
        validate_shape(&slices, unobserved, new.note.as_deref())
            .map_err(AllocationError::Invalid)?;
        let mut slices = slices;
        slices.sort();
        let mut allocation = Allocation {
            id: AllocationId(0),
            local_date: new.day.date,
            time_zone: new.time_zone.clone(),
            utc_offset_minutes: new.utc_offset_minutes,
            project: new.project,
            category: new.category,
            note: new.note.clone(),
            status,
            origin,
            suggestion_id,
            basis: new.basis.restricted_to(&slices),
            slices,
            unobserved,
            evidence,
            engine_version: ENGINE_VERSION,
            created_at: at,
            updated_at: at,
            approved_at: None,
        };
        allocation.evidence.sort();
        allocation.evidence.dedup();
        let day = new.day;
        allocation_write(self, |tx| {
            check_project(tx, allocation.project)?;
            if status != AllocationStatus::Rejected {
                match allocation.unobserved {
                    Some(range) => check_unobserved(tx, Some(&day), range, AllocationId(0))?,
                    None => check_slices(tx, Some(&day), &allocation.slices, &[])?,
                }
            } else {
                check_slices_shape_only(&day, &allocation.slices)?;
            }
            let id = store(tx, &allocation, true)?;
            let mut stored = allocation.clone();
            stored.id = id;
            let action = if status == AllocationStatus::Rejected {
                "reject"
            } else {
                "create"
            };
            event(tx, id, &[], action, None, Some(snapshot(&stored)?), at)?;
            Ok(id)
        })
    }

    /// Edits a draft's project, category or note. A suggestion's origin becomes
    /// `suggestion_edited`.
    ///
    /// # Errors
    /// [`AllocationError::Approved`], [`AllocationError::NotDraft`], project and note
    /// rules; backend failures.
    pub fn edit_allocation(
        &mut self,
        id: AllocationId,
        edit: &AllocationEdit,
        at: DateTime<Utc>,
    ) -> Result<(), AllocationError> {
        allocation_write(self, |tx| {
            let before = require_draft(tx, id, "edited")?;
            let mut after = before.clone();
            if let Some(project) = edit.project {
                if project != before.project {
                    check_project(tx, project)?;
                }
                after.project = project;
            }
            if let Some(category) = edit.category {
                after.category = category;
            }
            if let Some(note) = &edit.note {
                after.note = note
                    .as_ref()
                    .map(|n| n.trim().to_owned())
                    .filter(|n| !n.is_empty());
            }
            validate_note(after.note.as_deref())?;
            if after.origin == AllocationOrigin::Suggestion {
                after.origin = AllocationOrigin::SuggestionEdited;
            }
            after.updated_at = at;
            store(tx, &after, false)?;
            event(
                tx,
                id,
                &[],
                "edit",
                Some(snapshot(&before)?),
                Some(snapshot(&after)?),
                at,
            )?;
            Ok(())
        })
    }

    /// Splits a draft in two; returns the new allocation. Both keep the project,
    /// category and note.
    ///
    /// # Errors
    /// [`AllocationError::NotDraft`] or [`AllocationError::Invalid`] when one side would
    /// be empty; backend failures.
    pub fn split_allocation(
        &mut self,
        id: AllocationId,
        split: &Split,
        at: DateTime<Utc>,
    ) -> Result<AllocationId, AllocationError> {
        allocation_write(self, |tx| {
            let before = require_draft(tx, id, "split")?;
            let mut kept = before.clone();
            let mut moved = before.clone();
            match (split, before.unobserved) {
                (Split::At(t), Some(range)) => {
                    if *t <= range.start || *t >= range.end {
                        return Err(AllocationError::Invalid("split inside the time range"));
                    }
                    kept.unobserved = Some(UnobservedRange { end: *t, ..range });
                    moved.unobserved = Some(UnobservedRange { start: *t, ..range });
                }
                (Split::Slices(_), Some(_)) => {
                    return Err(AllocationError::Invalid(
                        "unobserved time is split at a time",
                    ));
                }
                (Split::At(t), None) => {
                    let (a, b) = split_slices_at(&before.slices, *t);
                    kept.slices = a;
                    moved.slices = b;
                }
                (Split::Slices(chosen), None) => {
                    if !chosen.iter().all(|c| before.slices.contains(c)) {
                        return Err(AllocationError::Invalid("choose slices of this entry"));
                    }
                    kept.slices = before
                        .slices
                        .iter()
                        .filter(|s| !chosen.contains(s))
                        .copied()
                        .collect();
                    moved.slices = before
                        .slices
                        .iter()
                        .filter(|s| chosen.contains(s))
                        .copied()
                        .collect();
                }
            }
            if before.unobserved.is_none() && (kept.slices.is_empty() || moved.slices.is_empty()) {
                return Err(AllocationError::Invalid("both parts need some time"));
            }
            for part in [&mut kept, &mut moved] {
                part.basis = before.basis.restricted_to(&part.slices);
                part.evidence = evidence_for(&before.evidence, &part.basis);
                if part.origin == AllocationOrigin::Suggestion {
                    part.origin = AllocationOrigin::SuggestionEdited;
                }
                part.updated_at = at;
            }
            moved.created_at = at;
            store(tx, &kept, false)?;
            let new_id = store(tx, &moved, true)?;
            moved.id = new_id;
            event(
                tx,
                id,
                &[new_id],
                "split",
                Some(snapshot(&before)?),
                Some(json!({ "kept": snapshot(&kept)?, "new": snapshot(&moved)? })),
                at,
            )?;
            Ok(new_id)
        })
    }

    /// Merges drafts of one day into `target`; the others are removed.
    ///
    /// # Errors
    /// [`AllocationError::NotDraft`], [`AllocationError::DifferentDays`] or
    /// [`AllocationError::Invalid`] for unobserved time; backend failures.
    pub fn merge_allocations(
        &mut self,
        target: AllocationId,
        others: &[AllocationId],
        at: DateTime<Utc>,
    ) -> Result<(), AllocationError> {
        if others.is_empty() || others.contains(&target) {
            return Err(AllocationError::Invalid("choose other entries to merge"));
        }
        allocation_write(self, |tx| {
            let before = require_draft(tx, target, "merged")?;
            let mut sources = Vec::new();
            for &id in others {
                let source = require_draft(tx, id, "merged")?;
                if source.local_date != before.local_date {
                    return Err(AllocationError::DifferentDays);
                }
                sources.push(source);
            }
            if before.unobserved.is_some() || sources.iter().any(|s| s.unobserved.is_some()) {
                return Err(AllocationError::Invalid("unobserved time cannot be merged"));
            }
            let mut after = before.clone();
            for source in &sources {
                after.slices.extend(source.slices.iter().copied());
                after.evidence.extend(source.evidence.iter().cloned());
                after.basis = after.basis.joined(&source.basis);
            }
            after.slices.sort();
            after.evidence.sort();
            after.evidence.dedup();
            if after.origin == AllocationOrigin::Suggestion {
                after.origin = AllocationOrigin::SuggestionEdited;
            }
            after.updated_at = at;
            for source in &sources {
                tx.execute("DELETE FROM allocations WHERE id = ?1", [source.id.0])
                    .map_err(map_err)?;
            }
            store(tx, &after, false)?;
            let merged = sources
                .iter()
                .map(snapshot)
                .collect::<Result<Vec<_>, _>>()?;
            event(
                tx,
                target,
                others,
                "merge",
                Some(json!({ "target": snapshot(&before)?, "merged": merged })),
                Some(snapshot(&after)?),
                at,
            )?;
            Ok(())
        })
    }

    /// Approves drafts: all or none. Every slice's row must still exist, contain it, and
    /// belong to a finished session.
    ///
    /// # Errors
    /// [`AllocationError::NotDraft`], [`AllocationError::SourceMissing`],
    /// [`AllocationError::OutsideSource`], [`AllocationError::SessionActive`]; backend
    /// failures.
    pub fn approve_allocations(
        &mut self,
        ids: &[AllocationId],
        at: DateTime<Utc>,
    ) -> Result<(), AllocationError> {
        allocation_write(self, |tx| {
            for &id in ids {
                let before = require_draft(tx, id, "approved")?;
                recheck(tx, &before)?;
                let mut after = before.clone();
                after.status = AllocationStatus::Approved;
                after.approved_at = Some(at);
                after.updated_at = at;
                store(tx, &after, false)?;
                event(
                    tx,
                    id,
                    &[],
                    "approve",
                    Some(snapshot(&before)?),
                    Some(snapshot(&after)?),
                    at,
                )?;
            }
            Ok(())
        })
    }

    /// Rejects a draft: its time returns to the suggestions.
    ///
    /// # Errors
    /// [`AllocationError::NotDraft`]; backend failures.
    pub fn reject_allocation(
        &mut self,
        id: AllocationId,
        at: DateTime<Utc>,
    ) -> Result<(), AllocationError> {
        allocation_write(self, |tx| {
            let before = require_draft(tx, id, "rejected")?;
            let mut after = before.clone();
            after.status = AllocationStatus::Rejected;
            after.updated_at = at;
            store(tx, &after, false)?;
            event(
                tx,
                id,
                &[],
                "reject",
                Some(snapshot(&before)?),
                Some(snapshot(&after)?),
                at,
            )?;
            Ok(())
        })
    }

    /// Reopens an approved or rejected allocation as a draft. A rejected one must still
    /// be free of other allocations.
    ///
    /// # Errors
    /// [`AllocationError::Invalid`] for a draft; rule violations of a rejected one;
    /// backend failures.
    pub fn reopen_allocation(
        &mut self,
        id: AllocationId,
        at: DateTime<Utc>,
    ) -> Result<(), AllocationError> {
        allocation_write(self, |tx| {
            let before = require(tx, id)?;
            match before.status {
                AllocationStatus::Draft => {
                    return Err(AllocationError::Invalid("the entry is already a draft"));
                }
                AllocationStatus::Rejected => match before.unobserved {
                    Some(range) => check_unobserved(tx, None, range, id)?,
                    None => check_overlaps_only(tx, &before)?,
                },
                AllocationStatus::Approved => {}
            }
            let mut after = before.clone();
            after.status = AllocationStatus::Draft;
            after.approved_at = None;
            after.updated_at = at;
            store(tx, &after, false)?;
            event(
                tx,
                id,
                &[],
                "reopen",
                Some(snapshot(&before)?),
                Some(snapshot(&after)?),
                at,
            )?;
            Ok(())
        })
    }

    /// Deletes a draft or rejected allocation. Approved ones cannot be deleted.
    ///
    /// # Errors
    /// [`AllocationError::Approved`]; backend failures.
    pub fn delete_allocation(
        &mut self,
        id: AllocationId,
        at: DateTime<Utc>,
    ) -> Result<(), AllocationError> {
        allocation_write(self, |tx| {
            let before = require(tx, id)?;
            if before.status == AllocationStatus::Approved {
                return Err(AllocationError::Approved);
            }
            tx.execute("DELETE FROM allocations WHERE id = ?1", [id.0])
                .map_err(map_err)?;
            event(
                tx,
                id,
                &[],
                "delete_draft",
                Some(snapshot(&before)?),
                None,
                at,
            )?;
            Ok(())
        })
    }
}

fn require_draft(
    tx: &Transaction<'_>,
    id: AllocationId,
    action: &'static str,
) -> Result<Allocation, AllocationError> {
    let allocation = require(tx, id)?;
    match allocation.status {
        AllocationStatus::Draft => Ok(allocation),
        AllocationStatus::Approved => Err(AllocationError::Approved),
        AllocationStatus::Rejected => Err(AllocationError::NotDraft(action)),
    }
}

fn validate_note(note: Option<&str>) -> Result<(), AllocationError> {
    validate_shape(
        &[],
        Some(UnobservedRange {
            start: DateTime::<Utc>::MIN_UTC,
            end: DateTime::<Utc>::MAX_UTC,
        }),
        note,
    )
    .map_err(AllocationError::Invalid)
}

/// A rejected suggestion only needs to lie in its day; its time is not taken.
fn check_slices_shape_only(day: &DayWindow, slices: &[Slice]) -> Result<(), AllocationError> {
    if slices
        .iter()
        .any(|s| s.start < day.start || s.end > day.end)
    {
        return Err(AllocationError::OutsideDay(day.date));
    }
    Ok(())
}

/// Reopening a rejected allocation: its time must be free again. Its rows may have
/// changed since, so they are re-checked too.
fn check_overlaps_only(
    tx: &Transaction<'_>,
    allocation: &Allocation,
) -> Result<(), AllocationError> {
    check_slices(tx, None, &allocation.slices, &[allocation.id])
}
