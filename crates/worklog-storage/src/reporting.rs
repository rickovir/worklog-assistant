//! Range queries for daily reports (ADR-0006). Aggregation itself lives in
//! `worklog_core::reporting`; this module only loads the rows of a UTC window.

use chrono::{DateTime, Utc};
use rusqlite::Connection;
use worklog_core::{
    Activity, DayRecords, IdlePeriod, IdlePeriodId, PrivacyPolicy, SessionId, StoreError,
    TrackingSession,
};

use crate::connection::map_err;
use crate::convert::{from_millis, parse_text, to_millis};
use crate::store::{
    SESSION_SELECT, SqliteStore, activity_from_row, privacy_policy_in, session_from_row,
};

/// Sessions overlapping `[?1, ?2)`: they start before the window ends and end after it
/// starts. Zero-length sessions inside the window are included, and so is any active
/// session (its effective end, a heartbeat or "now", is decided by the caller).
const SESSION_OVERLAP: &str = "started_at < ?2
    AND (status = 'active' OR coalesce(ended_at, last_heartbeat_at) > ?1 OR started_at >= ?1)";

/// Segments of the overlapping sessions that overlap the window. The open segment of an
/// active session is included even if its last checkpoint is before the window, so a
/// live tail can extend it.
fn segment_filter() -> String {
    format!(
        "session_id IN (SELECT id FROM tracking_sessions WHERE {SESSION_OVERLAP})
         AND started_at < ?2
         AND (ended_at > ?1
              OR session_id IN (SELECT id FROM tracking_sessions WHERE status = 'active'))"
    )
}

fn activities_sql() -> String {
    format!(
        "SELECT id, session_id, started_at, ended_at, pid, process_name, executable_path,
                window_title, title_state
         FROM activities WHERE {} ORDER BY started_at, id",
        segment_filter()
    )
}

fn idle_periods_sql() -> String {
    format!(
        "SELECT id, session_id, started_at, ended_at, reason
         FROM idle_periods WHERE {} ORDER BY started_at, id",
        segment_filter()
    )
}

impl SqliteStore {
    /// Sessions overlapping the UTC window `[start, end)`, in start order.
    ///
    /// # Errors
    ///
    /// [`StoreError`] on backend failure.
    pub fn sessions_overlapping(
        &self,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<Vec<TrackingSession>, StoreError> {
        query_sessions(&self.conn, to_millis(start), to_millis(end))
    }

    /// Sessions, activities and idle periods overlapping the UTC window `[start, end)`,
    /// read in one transaction so they form a consistent snapshot while other
    /// connections write. Activities have the current privacy policy re-applied.
    ///
    /// Rows are not clipped; `worklog_core::build_daily_dashboard` does that.
    ///
    /// # Errors
    ///
    /// [`StoreError`] on backend failure.
    pub fn day_records(
        &self,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<DayRecords, StoreError> {
        Ok(self.export_snapshot(start, end)?.records)
    }

    /// Like [`Self::day_records`] for an arbitrary window (an export's date range), plus
    /// the privacy policy that was applied, all read in the same transaction. Read-only:
    /// nothing is written, and on an [`crate::OpenMode::ReadOnly`] connection nothing
    /// can be.
    ///
    /// # Errors
    ///
    /// [`StoreError`] on backend failure.
    pub fn export_snapshot(
        &self,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<RecordSnapshot, StoreError> {
        self.read_snapshot(|conn| record_snapshot_in(conn, start, end))
    }

    /// Runs `read` in one deferred read transaction on this store's connection and
    /// returns what it read. With WAL the first read fixes the snapshot and never blocks
    /// the writer, so everything `read` reads (on the connection it is given, or on
    /// `self.conn`, which is the same connection) is one consistent state. Not
    /// reentrant: `read` must not start a transaction of its own.
    pub(crate) fn read_snapshot<T>(
        &self,
        read: impl FnOnce(&Connection) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        let tx = self.conn.unchecked_transaction().map_err(map_err)?;
        let value = read(&tx)?;
        tx.commit().map_err(map_err)?;
        Ok(value)
    }
}

/// The privacy policy and the rows overlapping the UTC window `[start, end)`, read on
/// `conn` without a transaction of its own (the caller provides one).
pub(crate) fn record_snapshot_in(
    conn: &Connection,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Result<RecordSnapshot, StoreError> {
    let policy = privacy_policy_in(conn)?;
    let records = records_in(conn, &policy, start, end)?;
    Ok(RecordSnapshot { records, policy })
}

/// Sessions, activities (with `policy` re-applied) and idle periods overlapping the UTC
/// window `[start, end)`, read on `conn` without a transaction of its own.
pub(crate) fn records_in(
    conn: &Connection,
    policy: &PrivacyPolicy,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Result<DayRecords, StoreError> {
    let (start, end) = (to_millis(start), to_millis(end));
    let sessions = query_sessions(conn, start, end)?;
    let activities = {
        let mut stmt = conn.prepare_cached(&activities_sql()).map_err(map_err)?;
        let rows = stmt
            .query_map([start, end], activity_from_row)
            .map_err(map_err)?;
        rows.map(|row| row.map(|a| policy.filter_stored(a)))
            .collect::<Result<Vec<Activity>, _>>()
            .map_err(map_err)?
    };
    let idle_periods = {
        let mut stmt = conn.prepare_cached(&idle_periods_sql()).map_err(map_err)?;
        let rows = stmt
            .query_map([start, end], |row| {
                Ok(IdlePeriod {
                    id: IdlePeriodId(row.get(0)?),
                    session_id: SessionId(row.get(1)?),
                    started_at: from_millis(row.get(2)?)?,
                    ended_at: from_millis(row.get(3)?)?,
                    reason: parse_text(&row.get::<_, String>(4)?)?,
                })
            })
            .map_err(map_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(map_err)?
    };
    Ok(DayRecords {
        sessions,
        activities,
        idle_periods,
    })
}

/// Records of a UTC window and the privacy policy applied to them, from one read
/// transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordSnapshot {
    /// Sessions, privacy-filtered activities and idle periods overlapping the window.
    pub records: DayRecords,
    /// The policy that was applied to `records.activities`.
    pub policy: PrivacyPolicy,
}

fn query_sessions(
    conn: &Connection,
    start: i64,
    end: i64,
) -> Result<Vec<TrackingSession>, StoreError> {
    let mut stmt = conn
        .prepare_cached(&format!(
            "{SESSION_SELECT} WHERE {SESSION_OVERLAP} ORDER BY started_at, id"
        ))
        .map_err(map_err)?;
    let rows = stmt
        .query_map([start, end], session_from_row)
        .map_err(map_err)?;
    rows.collect::<Result<_, _>>().map_err(map_err)
}

#[cfg(test)]
mod tests {
    use worklog_core::{
        ActivityDetails, ActivityStore, IdleReason, MatchKind, NewSegment, OpenSegment,
        PrivacyAction, PrivacyRule, SegmentUpdate, SessionStatus, TitleState,
    };

    use super::*;
    use crate::{OpenMode, StoreOptions};

    /// 2027-01-15T08:00:00Z; the test "day" is `[t(0), t(DAY))`.
    fn t(seconds: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(1_800_000_000 + seconds, 0).unwrap()
    }

    const DAY: i64 = 86_400;

    fn details(name: &str) -> ActivityDetails {
        ActivityDetails {
            pid: Some(7),
            process_name: Some(name.into()),
            executable_path: Some(format!(r"C:\Apps\{name}")),
            window_title: Some("secret plan".into()),
            title_state: TitleState::Full,
        }
    }

    fn open(
        store: &mut SqliteStore,
        session: SessionId,
        prev: Option<OpenSegment>,
        segment: NewSegment,
        at: DateTime<Utc>,
    ) -> OpenSegment {
        store
            .apply_update(&SegmentUpdate {
                session_id: session,
                heartbeat_at: at,
                extend: prev.map(|p| (p, at)),
                discard: None,
                open: Some((segment, at)),
            })
            .unwrap()
            .unwrap()
    }

    /// One stopped session `[from, to)` with a single activity.
    fn stopped_session(store: &mut SqliteStore, from: i64, to: i64, app: &str) -> SessionId {
        let session = store.start_session(t(from)).unwrap();
        let seg = open(
            store,
            session.id,
            None,
            NewSegment::Activity(details(app)),
            t(from),
        );
        store
            .finish_session(
                session.id,
                t(to),
                SessionStatus::Stopped,
                Some((seg, t(to))),
            )
            .unwrap();
        session.id
    }

    #[test]
    fn day_records_returns_only_rows_overlapping_the_window() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let before = stopped_session(&mut store, -7_200, -3_600, "Old.exe");
        let touching = stopped_session(&mut store, -600, 0, "Touch.exe");
        let crossing = stopped_session(&mut store, -300, 300, "Cross.exe");
        let inside = stopped_session(&mut store, 1_000, 2_000, "Code.exe");
        let after = stopped_session(&mut store, DAY, DAY + 60, "Next.exe");

        let records = store.day_records(t(0), t(DAY)).unwrap();
        let ids: Vec<_> = records.sessions.iter().map(|s| s.id).collect();
        assert_eq!(ids, [crossing, inside]);
        let apps: Vec<_> = records
            .activities
            .iter()
            .map(|a| a.details.process_name.as_deref().unwrap())
            .collect();
        assert_eq!(apps, ["Cross.exe", "Code.exe"]);
        for excluded in [before, touching, after] {
            assert!(records.activities.iter().all(|a| a.session_id != excluded));
        }
        assert_eq!(
            store.sessions_overlapping(t(0), t(DAY)).unwrap(),
            records.sessions
        );
    }

    #[test]
    fn day_records_includes_idle_periods_and_the_active_session() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let session = store.start_session(t(-120)).unwrap();
        let act = open(
            &mut store,
            session.id,
            None,
            NewSegment::Activity(details("Code.exe")),
            t(-120),
        );
        // The open idle period's last checkpoint is still before the window starts.
        open(
            &mut store,
            session.id,
            Some(act),
            NewSegment::Idle(IdleReason::Locked),
            t(-60),
        );

        let records = store.day_records(t(0), t(DAY)).unwrap();
        assert_eq!(records.sessions.len(), 1);
        assert_eq!(records.sessions[0].status, SessionStatus::Active);
        assert_eq!(records.idle_periods.len(), 1);
        assert_eq!(records.idle_periods[0].reason, IdleReason::Locked);
        // The closed activity ended before the window; the open segment is kept so a
        // live tail can extend it. The closed one is kept too (active session); core
        // clipping drops it.
        assert_eq!(records.activities.len(), 1);
    }

    #[test]
    fn day_records_reapplies_the_current_privacy_policy() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        stopped_session(&mut store, 100, 200, "Slack.exe");
        store
            .add_privacy_rule(
                &PrivacyRule::new(MatchKind::ProcessName, "slack", PrivacyAction::Exclude).unwrap(),
                t(300),
            )
            .unwrap();

        let records = store.day_records(t(0), t(DAY)).unwrap();
        let details = &records.activities[0].details;
        assert_eq!(details.title_state, TitleState::Excluded);
        assert!(details.process_name.is_none() && details.window_title.is_none());
    }

    #[test]
    fn segment_queries_use_the_session_start_indexes() {
        let store = SqliteStore::open_in_memory().unwrap();
        for (sql, index) in [
            (activities_sql(), "ix_activities_session_start"),
            (idle_periods_sql(), "ix_idle_periods_session_start"),
        ] {
            let plan: Vec<String> = store
                .conn
                .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                .unwrap()
                .query_map([0_i64, 1_i64], |row| row.get::<_, String>(3))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            assert!(
                plan.iter().any(|step| step.contains(index)),
                "{index} not used: {plan:?}"
            );
        }
    }

    #[test]
    fn export_snapshot_covers_multiple_days_and_returns_the_applied_policy() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let day1 = stopped_session(&mut store, 100, 200, "Code.exe");
        let crossing = stopped_session(&mut store, DAY - 60, DAY + 60, "Slack.exe");
        let day3 = stopped_session(&mut store, 2 * DAY + 10, 2 * DAY + 20, "chrome.exe");
        let outside = stopped_session(&mut store, 3 * DAY + 10, 3 * DAY + 20, "Late.exe");
        store
            .add_privacy_rule(
                &PrivacyRule::new(MatchKind::ProcessName, "slack", PrivacyAction::Exclude).unwrap(),
                t(5 * DAY),
            )
            .unwrap();

        let snapshot = store.export_snapshot(t(0), t(3 * DAY)).unwrap();
        let ids: Vec<_> = snapshot.records.sessions.iter().map(|s| s.id).collect();
        assert_eq!(ids, [day1, crossing, day3]);
        assert!(!ids.contains(&outside));
        assert_eq!(snapshot.policy.rules.len(), 1);
        let crossing_activity = snapshot
            .records
            .activities
            .iter()
            .find(|a| a.session_id == crossing)
            .unwrap();
        assert_eq!(crossing_activity.details.title_state, TitleState::Excluded);
        assert!(crossing_activity.details.process_name.is_none());
        // `day_records` is the same read without the policy.
        assert_eq!(
            store.day_records(t(0), t(3 * DAY)).unwrap(),
            snapshot.records
        );
    }

    #[test]
    fn export_snapshot_on_a_read_only_connection_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("worklog.db");
        {
            let mut writer =
                SqliteStore::open(&path, OpenMode::ReadWriteMigrate, StoreOptions::default())
                    .unwrap();
            stopped_session(&mut writer, 100, 200, "Code.exe");
            let session = writer.start_session(t(300)).unwrap();
            open(
                &mut writer,
                session.id,
                None,
                NewSegment::Idle(IdleReason::Inactivity),
                t(300),
            );
        }
        let dump = |store: &SqliteStore| -> Vec<String> {
            let mut rows = Vec::new();
            for table in [
                "tracking_sessions",
                "activities",
                "idle_periods",
                "privacy_rules",
                "settings",
            ] {
                let mut stmt = store
                    .conn
                    .prepare(&format!("SELECT * FROM {table} ORDER BY 1"))
                    .unwrap();
                let columns = stmt.column_count();
                let mut query = stmt.query([]).unwrap();
                while let Some(row) = query.next().unwrap() {
                    let values: Vec<String> = (0..columns)
                        .map(|i| format!("{:?}", row.get_ref(i).unwrap()))
                        .collect();
                    rows.push(format!("{table}: {}", values.join("|")));
                }
            }
            rows
        };

        let reader = SqliteStore::open(&path, OpenMode::ReadOnly, StoreOptions::default()).unwrap();
        let before = dump(&reader);
        let snapshot = reader.export_snapshot(t(0), t(DAY)).unwrap();
        assert_eq!(snapshot.records.sessions.len(), 2);
        assert_eq!(dump(&reader), before);
        // The active session was neither recovered nor closed by the read.
        assert!(
            snapshot
                .records
                .sessions
                .iter()
                .any(|s| s.status == SessionStatus::Active)
        );
    }
}
