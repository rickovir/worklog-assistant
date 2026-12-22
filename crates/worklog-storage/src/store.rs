//! [`SqliteStore`]: one connection plus the repository operations on it.

use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, Row, Transaction, params};
use worklog_core::{
    Activity, ActivityDetails, ActivityId, ActivityStore, IdlePeriod, IdlePeriodId, NewSegment,
    OpenSegment, PrivacyPolicy, PrivacyRule, PrivacyRuleId, SegmentUpdate, SessionId,
    SessionStatus, StoreError, TitleCaptureMode, TrackingSession,
};

use crate::connection::{self, OpenMode, StoreOptions, map_err, write};
use crate::convert::{from_millis, parse_text, to_millis, to_pid};
use crate::{backup, migrations};

const TITLE_MODE_KEY: &str = "title_mode";

/// One SQLite connection with repository operations. Not `Sync`: each thread or process
/// that needs the database opens its own store.
#[derive(Debug)]
pub struct SqliteStore {
    pub(crate) conn: Connection,
    pub(crate) options: StoreOptions,
    pre_migration_backup: Option<PathBuf>,
}

impl SqliteStore {
    /// Opens the database at `path`.
    ///
    /// [`OpenMode::ReadWriteMigrate`] creates the file if needed and applies pending
    /// migrations; every other mode requires the current schema version.
    ///
    /// Before an existing database is upgraded, a verified backup is written next to it
    /// (`<name>.pre-v<N>.bak`, see ADR-0010). If the backup cannot be created and
    /// verified, nothing is migrated and an error is returned.
    ///
    /// # Errors
    ///
    /// [`StoreError::SchemaVersion`] on an unknown schema, [`StoreError::Busy`] if the
    /// database stays locked, or [`StoreError::Backend`] for other SQLite failures,
    /// including a backup that failed verification.
    pub fn open(path: &Path, mode: OpenMode, options: StoreOptions) -> Result<Self, StoreError> {
        Self::open_with_backup_fault(path, mode, options, &backup::no_fault)
    }

    /// [`Self::open`] with a hook run on the backup after it is written and before it is
    /// verified. Production passes [`backup::no_fault`]; tests inject a damaged backup.
    pub(crate) fn open_with_backup_fault(
        path: &Path,
        mode: OpenMode,
        options: StoreOptions,
        fault: backup::BackupFault<'_>,
    ) -> Result<Self, StoreError> {
        let mut conn = connection::open(path, mode, options)?;
        let pre_migration_backup = match mode {
            OpenMode::ReadWriteMigrate => {
                let backup =
                    backup::backup_before_upgrade(&conn, path, migrations::SCHEMA_VERSION, fault)?;
                migrations::migrate(&mut conn, options)?;
                backup
            }
            OpenMode::ReadOnly | OpenMode::Observer | OpenMode::Immutable => {
                migrations::verify(&conn)?;
                None
            }
        };
        Ok(Self {
            conn,
            options,
            pre_migration_backup,
        })
    }

    /// The verified backup written before this open upgraded the schema, if it did.
    #[must_use]
    pub fn pre_migration_backup(&self) -> Option<&Path> {
        self.pre_migration_backup.as_deref()
    }

    /// Opens a migrated private in-memory database (tests and tools).
    ///
    /// # Errors
    ///
    /// [`StoreError::Backend`] if SQLite cannot be initialised.
    pub fn open_in_memory() -> Result<Self, StoreError> {
        let options = StoreOptions::default();
        let mut conn = connection::open_in_memory(options)?;
        migrations::migrate(&mut conn, options)?;
        Ok(Self {
            conn,
            options,
            pre_migration_backup: None,
        })
    }

    // ----- sessions -------------------------------------------------------------------

    /// The active session, if any process has one.
    ///
    /// # Errors
    ///
    /// [`StoreError`] on backend failure.
    pub fn active_session(&self) -> Result<Option<TrackingSession>, StoreError> {
        self.conn
            .query_row(
                &format!("{SESSION_SELECT} WHERE status = 'active'"),
                [],
                session_from_row,
            )
            .optional()
            .map_err(map_err)
    }

    /// A session by id.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] if it does not exist.
    pub fn session(&self, id: SessionId) -> Result<TrackingSession, StoreError> {
        self.conn
            .query_row(
                &format!("{SESSION_SELECT} WHERE id = ?1"),
                [id.0],
                session_from_row,
            )
            .optional()
            .map_err(map_err)?
            .ok_or(StoreError::NotFound {
                entity: "session",
                id: id.0,
            })
    }

    /// The most recent sessions, newest first.
    ///
    /// # Errors
    ///
    /// [`StoreError`] on backend failure.
    pub fn recent_sessions(&self, limit: u32) -> Result<Vec<TrackingSession>, StoreError> {
        let mut stmt = self
            .conn
            .prepare(&format!(
                "{SESSION_SELECT} ORDER BY started_at DESC, id DESC LIMIT ?1"
            ))
            .map_err(map_err)?;
        let rows = stmt.query_map([limit], session_from_row).map_err(map_err)?;
        rows.collect::<Result<_, _>>().map_err(map_err)
    }

    /// Marks every `active` session whose heartbeat is older than `stale_before` as
    /// `interrupted`, ending it at its last heartbeat. Sessions are never resumed.
    ///
    /// A live tracker (possibly in another process) heartbeats every checkpoint
    /// interval, so a recent heartbeat means the session is still owned and is left
    /// alone. Segment ends are clamped to the heartbeat defensively.
    ///
    /// # Errors
    ///
    /// [`StoreError`] on backend failure.
    fn recover_stale_sessions(
        &mut self,
        stale_before: DateTime<Utc>,
    ) -> Result<Vec<TrackingSession>, StoreError> {
        write(&mut self.conn, self.options, |tx| {
            let stale: Vec<TrackingSession> = {
                let mut stmt = tx
                    .prepare(&format!(
                        "{SESSION_SELECT} WHERE status = 'active' AND last_heartbeat_at < ?1"
                    ))
                    .map_err(map_err)?;
                let rows = stmt
                    .query_map([to_millis(stale_before)], session_from_row)
                    .map_err(map_err)?;
                rows.collect::<Result<_, _>>().map_err(map_err)?
            };
            for session in &stale {
                let heartbeat = to_millis(session.last_heartbeat_at);
                for table in ["activities", "idle_periods"] {
                    tx.execute(
                        &format!(
                            "UPDATE {table} SET ended_at = max(started_at, ?2)
                             WHERE session_id = ?1 AND ended_at > ?2"
                        ),
                        params![session.id.0, heartbeat],
                    )
                    .map_err(map_err)?;
                }
                tx.execute(
                    "UPDATE tracking_sessions SET status = 'interrupted', ended_at = last_heartbeat_at
                     WHERE id = ?1",
                    [session.id.0],
                )
                .map_err(map_err)?;
            }
            Ok(stale
                .into_iter()
                .map(|s| TrackingSession {
                    ended_at: Some(s.last_heartbeat_at),
                    status: SessionStatus::Interrupted,
                    ..s
                })
                .collect())
        })
    }

    // ----- activities and idle periods ------------------------------------------------

    /// Activities of a session in time order, with the current privacy policy re-applied
    /// so rules added later also hide older rows.
    ///
    /// # Errors
    ///
    /// [`StoreError`] on backend failure.
    pub fn activities(&self, session_id: SessionId) -> Result<Vec<Activity>, StoreError> {
        let policy = self.load_privacy_policy()?;
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, session_id, started_at, ended_at, pid, process_name, executable_path,
                        window_title, title_state
                 FROM activities WHERE session_id = ?1 ORDER BY started_at, id",
            )
            .map_err(map_err)?;
        let rows = stmt
            .query_map([session_id.0], activity_from_row)
            .map_err(map_err)?;
        rows.map(|row| row.map(|a| policy.filter_stored(a)))
            .collect::<Result<_, _>>()
            .map_err(map_err)
    }

    /// Idle periods of a session in time order.
    ///
    /// # Errors
    ///
    /// [`StoreError`] on backend failure.
    pub fn idle_periods(&self, session_id: SessionId) -> Result<Vec<IdlePeriod>, StoreError> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, session_id, started_at, ended_at, reason
                 FROM idle_periods WHERE session_id = ?1 ORDER BY started_at, id",
            )
            .map_err(map_err)?;
        let rows = stmt
            .query_map([session_id.0], |row| {
                Ok(IdlePeriod {
                    id: IdlePeriodId(row.get(0)?),
                    session_id: SessionId(row.get(1)?),
                    started_at: from_millis(row.get(2)?)?,
                    ended_at: from_millis(row.get(3)?)?,
                    reason: parse_text(&row.get::<_, String>(4)?)?,
                })
            })
            .map_err(map_err)?;
        rows.collect::<Result<_, _>>().map_err(map_err)
    }

    // ----- privacy --------------------------------------------------------------------

    pub(crate) fn load_privacy_policy(&self) -> Result<PrivacyPolicy, StoreError> {
        privacy_policy_in(&self.conn)
    }

    /// Stores a new privacy rule and returns it with its id.
    ///
    /// # Errors
    ///
    /// [`StoreError`] on backend failure (including a blank pattern).
    pub fn add_privacy_rule(
        &mut self,
        rule: &PrivacyRule,
        now: DateTime<Utc>,
    ) -> Result<PrivacyRule, StoreError> {
        let id = write(&mut self.conn, self.options, |tx| {
            tx.execute(
                "INSERT INTO privacy_rules (match_kind, pattern, action, enabled, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    rule.match_kind.as_str(),
                    rule.pattern,
                    rule.action.as_str(),
                    rule.enabled,
                    to_millis(now)
                ],
            )
            .map_err(map_err)?;
            Ok(tx.last_insert_rowid())
        })?;
        Ok(PrivacyRule {
            id: Some(PrivacyRuleId(id)),
            ..rule.clone()
        })
    }

    /// Enables or disables a privacy rule.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] if the rule does not exist.
    pub fn set_privacy_rule_enabled(
        &mut self,
        id: PrivacyRuleId,
        enabled: bool,
    ) -> Result<(), StoreError> {
        write(&mut self.conn, self.options, |tx| {
            let changed = tx
                .execute(
                    "UPDATE privacy_rules SET enabled = ?2 WHERE id = ?1",
                    params![id.0, enabled],
                )
                .map_err(map_err)?;
            expect_one(changed, "privacy rule", id.0)
        })
    }

    /// Deletes a privacy rule.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] if the rule does not exist.
    pub fn delete_privacy_rule(&mut self, id: PrivacyRuleId) -> Result<(), StoreError> {
        write(&mut self.conn, self.options, |tx| {
            let changed = tx
                .execute("DELETE FROM privacy_rules WHERE id = ?1", [id.0])
                .map_err(map_err)?;
            expect_one(changed, "privacy rule", id.0)
        })
    }

    /// Sets the global title capture mode.
    ///
    /// # Errors
    ///
    /// [`StoreError`] on backend failure.
    pub fn set_title_mode(&mut self, mode: TitleCaptureMode) -> Result<(), StoreError> {
        write(&mut self.conn, self.options, |tx| {
            tx.execute(
                "INSERT INTO settings (key, value) VALUES (?1, ?2)
                 ON CONFLICT (key) DO UPDATE SET value = excluded.value",
                [TITLE_MODE_KEY, mode.as_str()],
            )
            .map_err(map_err)?;
            Ok(())
        })
    }
}

impl ActivityStore for SqliteStore {
    fn start_session(&mut self, at: DateTime<Utc>) -> Result<TrackingSession, StoreError> {
        let id = write(&mut self.conn, self.options, |tx| {
            let exists: bool = tx
                .query_row(
                    "SELECT EXISTS (SELECT 1 FROM tracking_sessions WHERE status = 'active')",
                    [],
                    |row| row.get(0),
                )
                .map_err(map_err)?;
            if exists {
                return Err(StoreError::ActiveSessionExists);
            }
            // The partial unique index is the backstop if two processes race here.
            tx.execute(
                "INSERT INTO tracking_sessions (started_at, last_heartbeat_at, status)
                 VALUES (?1, ?1, 'active')",
                [to_millis(at)],
            )
            .map_err(map_err)?;
            Ok(tx.last_insert_rowid())
        })?;
        Ok(TrackingSession {
            id: SessionId(id),
            started_at: at,
            ended_at: None,
            last_heartbeat_at: at,
            status: SessionStatus::Active,
        })
    }

    fn apply_update(&mut self, update: &SegmentUpdate) -> Result<Option<OpenSegment>, StoreError> {
        write(&mut self.conn, self.options, |tx| {
            if let Some((segment, ended_at)) = update.extend {
                set_segment_end(tx, segment, ended_at)?;
            }
            if let Some(id) = update.discard {
                let changed = tx
                    .execute("DELETE FROM activities WHERE id = ?1", [id.0])
                    .map_err(map_err)?;
                expect_one(changed, "activity", id.0)?;
            }
            let opened = match &update.open {
                Some((segment, started_at)) => {
                    Some(insert_segment(tx, update.session_id, segment, *started_at)?)
                }
                None => None,
            };
            let changed = tx
                .execute(
                    "UPDATE tracking_sessions SET last_heartbeat_at = max(last_heartbeat_at, ?2)
                     WHERE id = ?1 AND status = 'active'",
                    params![update.session_id.0, to_millis(update.heartbeat_at)],
                )
                .map_err(map_err)?;
            expect_one(changed, "active session", update.session_id.0)?;
            Ok(opened)
        })
    }

    fn finish_session(
        &mut self,
        session_id: SessionId,
        ended_at: DateTime<Utc>,
        status: SessionStatus,
        close: Option<(OpenSegment, DateTime<Utc>)>,
    ) -> Result<(), StoreError> {
        if status == SessionStatus::Active {
            return Err(StoreError::InvalidData(
                "cannot finish a session as active".into(),
            ));
        }
        write(&mut self.conn, self.options, |tx| {
            if let Some((segment, at)) = close {
                set_segment_end(tx, segment, at)?;
            }
            let changed = tx
                .execute(
                    "UPDATE tracking_sessions
                     SET status = ?2, ended_at = max(started_at, ?3),
                         last_heartbeat_at = max(last_heartbeat_at, ?3)
                     WHERE id = ?1 AND status = 'active'",
                    params![session_id.0, status.as_str(), to_millis(ended_at)],
                )
                .map_err(map_err)?;
            expect_one(changed, "active session", session_id.0)
        })
    }

    fn privacy_policy(&mut self) -> Result<PrivacyPolicy, StoreError> {
        self.load_privacy_policy()
    }

    fn recover_interrupted_sessions(
        &mut self,
        stale_before: DateTime<Utc>,
    ) -> Result<Vec<TrackingSession>, StoreError> {
        self.recover_stale_sessions(stale_before)
    }
}

pub(crate) const SESSION_SELECT: &str =
    "SELECT id, started_at, ended_at, last_heartbeat_at, status FROM tracking_sessions";

pub(crate) fn session_from_row(row: &Row<'_>) -> rusqlite::Result<TrackingSession> {
    Ok(TrackingSession {
        id: SessionId(row.get(0)?),
        started_at: from_millis(row.get(1)?)?,
        ended_at: row.get::<_, Option<i64>>(2)?.map(from_millis).transpose()?,
        last_heartbeat_at: from_millis(row.get(3)?)?,
        status: parse_text(&row.get::<_, String>(4)?)?,
    })
}

pub(crate) fn activity_from_row(row: &Row<'_>) -> rusqlite::Result<Activity> {
    Ok(Activity {
        id: ActivityId(row.get(0)?),
        session_id: SessionId(row.get(1)?),
        started_at: from_millis(row.get(2)?)?,
        ended_at: from_millis(row.get(3)?)?,
        details: ActivityDetails {
            pid: to_pid(row.get(4)?)?,
            process_name: row.get(5)?,
            executable_path: row.get(6)?,
            window_title: row.get(7)?,
            title_state: parse_text(&row.get::<_, String>(8)?)?,
        },
    })
}

fn set_segment_end(
    tx: &Transaction<'_>,
    segment: OpenSegment,
    ended_at: DateTime<Utc>,
) -> Result<(), StoreError> {
    let (table, id) = match segment {
        OpenSegment::Activity(id) => ("activities", id.0),
        OpenSegment::Idle(id) => ("idle_periods", id.0),
    };
    let changed = tx
        .execute(
            &format!("UPDATE {table} SET ended_at = ?2 WHERE id = ?1"),
            params![id, to_millis(ended_at)],
        )
        .map_err(map_err)?;
    expect_one(changed, table, id)
}

fn insert_segment(
    tx: &Transaction<'_>,
    session_id: SessionId,
    segment: &NewSegment,
    started_at: DateTime<Utc>,
) -> Result<OpenSegment, StoreError> {
    let at = to_millis(started_at);
    match segment {
        NewSegment::Activity(details) => {
            tx.execute(
                "INSERT INTO activities (session_id, started_at, ended_at, pid, process_name,
                                         executable_path, window_title, title_state)
                 VALUES (?1, ?2, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    session_id.0,
                    at,
                    details.pid,
                    details.process_name,
                    details.executable_path,
                    details.window_title,
                    details.title_state.as_str()
                ],
            )
            .map_err(map_err)?;
            Ok(OpenSegment::Activity(ActivityId(tx.last_insert_rowid())))
        }
        NewSegment::Idle(reason) => {
            tx.execute(
                "INSERT INTO idle_periods (session_id, started_at, ended_at, reason)
                 VALUES (?1, ?2, ?2, ?3)",
                params![session_id.0, at, reason.as_str()],
            )
            .map_err(map_err)?;
            Ok(OpenSegment::Idle(IdlePeriodId(tx.last_insert_rowid())))
        }
    }
}

fn expect_one(changed: usize, entity: &'static str, id: i64) -> Result<(), StoreError> {
    if changed == 1 {
        Ok(())
    } else {
        Err(StoreError::NotFound { entity, id })
    }
}

/// The privacy policy as stored: title mode and rules. Reads on `conn` (a store's
/// connection or a transaction of it), so it can be part of a larger read.
pub(crate) fn privacy_policy_in(conn: &Connection) -> Result<PrivacyPolicy, StoreError> {
    let title_mode = conn
        .query_row(
            "SELECT value FROM settings WHERE key = ?1",
            [TITLE_MODE_KEY],
            |row| parse_text::<TitleCaptureMode>(&row.get::<_, String>(0)?),
        )
        .optional()
        .map_err(map_err)?
        .unwrap_or_default();
    let mut stmt = conn
        .prepare("SELECT id, match_kind, pattern, action, enabled FROM privacy_rules ORDER BY id")
        .map_err(map_err)?;
    let rules = stmt
        .query_map([], |row| {
            Ok(PrivacyRule {
                id: Some(PrivacyRuleId(row.get(0)?)),
                match_kind: parse_text(&row.get::<_, String>(1)?)?,
                pattern: row.get(2)?,
                action: parse_text(&row.get::<_, String>(3)?)?,
                enabled: row.get(4)?,
            })
        })
        .map_err(map_err)?
        .collect::<Result<_, _>>()
        .map_err(map_err)?;
    Ok(PrivacyPolicy { title_mode, rules })
}

#[cfg(test)]
mod tests {
    use chrono::Duration;
    use worklog_core::{IdleReason, MatchKind, PrivacyAction, TitleState};

    use super::*;

    fn t(seconds: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(1_800_000_000 + seconds, 0).unwrap()
    }

    fn details(name: &str, title: &str) -> ActivityDetails {
        ActivityDetails {
            pid: Some(100),
            process_name: Some(name.into()),
            executable_path: Some(format!(r"C:\Apps\{name}")),
            window_title: Some(title.into()),
            title_state: TitleState::Full,
        }
    }

    fn open_activity(
        store: &mut SqliteStore,
        session: SessionId,
        d: ActivityDetails,
        at: DateTime<Utc>,
    ) -> OpenSegment {
        store
            .apply_update(&SegmentUpdate {
                session_id: session,
                heartbeat_at: at,
                extend: None,
                discard: None,
                open: Some((NewSegment::Activity(d), at)),
            })
            .unwrap()
            .unwrap()
    }

    #[test]
    fn migrated_schema_reports_current_version() {
        let store = SqliteStore::open_in_memory().unwrap();
        let version: i64 = store
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, migrations::SCHEMA_VERSION);
    }

    #[test]
    fn only_one_active_session_is_allowed() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let first = store.start_session(t(0)).unwrap();
        assert!(matches!(
            store.start_session(t(1)),
            Err(StoreError::ActiveSessionExists)
        ));
        store
            .finish_session(first.id, t(5), SessionStatus::Stopped, None)
            .unwrap();
        assert!(store.start_session(t(6)).is_ok());
    }

    #[test]
    fn unique_index_rejects_a_second_active_row_even_without_the_check() {
        let store = SqliteStore::open_in_memory().unwrap();
        let insert = "INSERT INTO tracking_sessions (started_at, last_heartbeat_at, status) VALUES (0, 0, 'active')";
        store.conn.execute(insert, []).unwrap();
        let err = map_err(store.conn.execute(insert, []).unwrap_err());
        assert!(matches!(err, StoreError::ActiveSessionExists));
    }

    #[test]
    fn segments_open_extend_and_finish_in_order() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let session = store.start_session(t(0)).unwrap();
        let code = open_activity(&mut store, session.id, details("Code.exe", "main.rs"), t(0));
        let idle = store
            .apply_update(&SegmentUpdate {
                session_id: session.id,
                heartbeat_at: t(400),
                extend: Some((code, t(100))),
                discard: None,
                open: Some((NewSegment::Idle(IdleReason::Inactivity), t(100))),
            })
            .unwrap()
            .unwrap();
        store
            .finish_session(
                session.id,
                t(500),
                SessionStatus::Stopped,
                Some((idle, t(500))),
            )
            .unwrap();

        let activities = store.activities(session.id).unwrap();
        assert_eq!(activities.len(), 1);
        assert_eq!(
            (activities[0].started_at, activities[0].ended_at),
            (t(0), t(100))
        );
        let idle = store.idle_periods(session.id).unwrap();
        assert_eq!(idle.len(), 1);
        assert_eq!(
            (idle[0].started_at, idle[0].ended_at, idle[0].reason),
            (t(100), t(500), IdleReason::Inactivity)
        );
        let session = store.session(session.id).unwrap();
        assert_eq!(session.status, SessionStatus::Stopped);
        assert_eq!(session.ended_at, Some(t(500)));
    }

    #[test]
    fn discard_removes_a_zero_length_activity() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let session = store.start_session(t(0)).unwrap();
        let OpenSegment::Activity(id) =
            open_activity(&mut store, session.id, details("a.exe", "x"), t(10))
        else {
            panic!("expected activity");
        };
        store
            .apply_update(&SegmentUpdate {
                session_id: session.id,
                heartbeat_at: t(20),
                extend: None,
                discard: Some(id),
                open: Some((NewSegment::Idle(IdleReason::Inactivity), t(10))),
            })
            .unwrap();
        assert!(store.activities(session.id).unwrap().is_empty());
    }

    #[test]
    fn update_against_a_finished_session_fails_and_rolls_back() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let session = store.start_session(t(0)).unwrap();
        store
            .finish_session(session.id, t(1), SessionStatus::Stopped, None)
            .unwrap();
        let result = store.apply_update(&SegmentUpdate {
            session_id: session.id,
            heartbeat_at: t(2),
            extend: None,
            discard: None,
            open: Some((NewSegment::Activity(details("a.exe", "x")), t(2))),
        });
        assert!(matches!(result, Err(StoreError::NotFound { .. })));
        assert!(
            store.activities(session.id).unwrap().is_empty(),
            "insert must roll back"
        );
    }

    #[test]
    fn schema_rejects_a_title_on_a_redacted_activity() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let session = store.start_session(t(0)).unwrap();
        let bad = ActivityDetails {
            title_state: TitleState::Redacted,
            ..details("a.exe", "leak")
        };
        let result = store.apply_update(&SegmentUpdate {
            session_id: session.id,
            heartbeat_at: t(0),
            extend: None,
            discard: None,
            open: Some((NewSegment::Activity(bad), t(0))),
        });
        assert!(matches!(result, Err(StoreError::Backend(_))));
    }

    #[test]
    fn recovery_interrupts_only_stale_sessions_and_ends_at_heartbeat() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let session = store.start_session(t(0)).unwrap();
        let code = open_activity(&mut store, session.id, details("Code.exe", "a"), t(0));
        store
            .apply_update(&SegmentUpdate {
                session_id: session.id,
                heartbeat_at: t(60),
                extend: Some((code, t(60))),
                discard: None,
                open: None,
            })
            .unwrap();

        // Heartbeat at 60 is not older than 30: still owned by a live tracker.
        assert!(
            store
                .recover_interrupted_sessions(t(30))
                .unwrap()
                .is_empty()
        );

        let recovered = store
            .recover_interrupted_sessions(t(60) + Duration::seconds(90))
            .unwrap();
        assert_eq!(recovered.len(), 1);
        let stored = store.session(session.id).unwrap();
        assert_eq!(stored.status, SessionStatus::Interrupted);
        assert_eq!(stored.ended_at, Some(t(60)));
        assert_eq!(store.activities(session.id).unwrap()[0].ended_at, t(60));
        assert!(store.active_session().unwrap().is_none());
    }

    #[test]
    fn privacy_rules_round_trip_and_apply_on_read() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let session = store.start_session(t(0)).unwrap();
        open_activity(
            &mut store,
            session.id,
            details("Slack.exe", "DM with Alex"),
            t(0),
        );

        let rule =
            PrivacyRule::new(MatchKind::ProcessName, "slack", PrivacyAction::Exclude).unwrap();
        let saved = store.add_privacy_rule(&rule, t(1)).unwrap();
        assert!(saved.id.is_some());
        assert_eq!(store.privacy_policy().unwrap().rules, vec![saved.clone()]);
        assert_eq!(
            store.activities(session.id).unwrap()[0].details.title_state,
            TitleState::Excluded
        );

        store
            .set_privacy_rule_enabled(saved.id.unwrap(), false)
            .unwrap();
        assert_eq!(
            store.activities(session.id).unwrap()[0].details.title_state,
            TitleState::Full
        );

        store.set_title_mode(TitleCaptureMode::Redacted).unwrap();
        assert_eq!(
            store.privacy_policy().unwrap().title_mode,
            TitleCaptureMode::Redacted
        );
        assert_eq!(
            store.activities(session.id).unwrap()[0]
                .details
                .window_title,
            None
        );

        store.delete_privacy_rule(saved.id.unwrap()).unwrap();
        assert!(store.privacy_policy().unwrap().rules.is_empty());
    }

    #[test]
    fn recent_sessions_are_newest_first() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let a = store.start_session(t(0)).unwrap();
        store
            .finish_session(a.id, t(10), SessionStatus::Stopped, None)
            .unwrap();
        let b = store.start_session(t(20)).unwrap();
        let ids: Vec<_> = store
            .recent_sessions(10)
            .unwrap()
            .into_iter()
            .map(|s| s.id)
            .collect();
        assert_eq!(ids, vec![b.id, a.id]);
    }
}
