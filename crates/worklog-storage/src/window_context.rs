//! Window context resolution when read (ADR-0017): privacy-filtered activities of a time
//! window, each with the repository and project its process name and title point at.
//! Only `activity_project_overrides` (your manual assignments) is ever written; activity
//! rows, evidence and mappings are only read.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use rusqlite::params;
use worklog_core::{Activity, ActivityId, StoreError};
use worklog_evidence::{
    AliasIndex, ContextRepository, ProjectId, WindowActivityEvidence, WindowContext,
    WindowContextResolver,
};

use crate::connection::{map_err, write};
use crate::convert::to_millis;
use crate::projects::aliases;
use crate::store::SqliteStore;

/// One activity with its window context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedActivity {
    /// The activity with the current privacy policy applied.
    pub activity: Activity,
    /// Its repository and project interpretation.
    pub context: WindowContext,
}

impl SqliteStore {
    /// The resolver built from the current repositories, links, aliases and manual
    /// assignments. Excluded repositories and clones are left out.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure or invalid stored data.
    pub fn window_context_resolver(&self) -> Result<WindowContextResolver, StoreError> {
        let repositories = self
            .known_repositories()?
            .into_iter()
            .filter(|known| !known.excluded)
            .map(|known| ContextRepository {
                repository: known.repository,
                project: known.project,
                clone_paths: known
                    .clones
                    .into_iter()
                    .filter(|clone| !clone.excluded)
                    .map(|clone| clone.path)
                    .collect(),
            })
            .collect();
        let mut folder_aliases = AliasIndex::default();
        for stored in aliases(&self.conn)? {
            folder_aliases.add(stored.project, stored.alias);
        }
        let title_keywords = self.active_alias_index(false)?;
        let mut resolver = WindowContextResolver::new(repositories, folder_aliases, title_keywords);
        for (activity, project) in self.activity_project_overrides()? {
            resolver.set_manual(activity, project);
        }
        Ok(resolver)
    }

    /// Activities overlapping `[start, end)`, privacy-filtered with the current policy,
    /// each with its window context. Nothing is written.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure or invalid stored data.
    pub fn resolve_window_activities(
        &self,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<Vec<ResolvedActivity>, StoreError> {
        let snapshot = self.export_snapshot(start, end)?;
        let resolver = self.window_context_resolver()?;
        Ok(snapshot
            .records
            .activities
            .into_iter()
            .map(|activity| {
                let evidence = WindowActivityEvidence::from_stored(&snapshot.policy, activity);
                let id = evidence.activity_id();
                let context = resolver.resolve(&evidence, id);
                ResolvedActivity {
                    activity: evidence.into_activity(),
                    context,
                }
            })
            .collect())
    }

    /// Your manual assignments of activities.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure.
    pub fn activity_project_overrides(
        &self,
    ) -> Result<BTreeMap<ActivityId, ProjectId>, StoreError> {
        let mut stmt = self
            .conn
            .prepare("SELECT activity_id, project_id FROM activity_project_overrides")
            .map_err(map_err)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((ActivityId(row.get(0)?), ProjectId(row.get(1)?)))
            })
            .map_err(map_err)?;
        rows.collect::<Result<_, _>>().map_err(map_err)
    }

    /// Assigns an activity to a project by hand; wins over every other rule. The
    /// activity row is not changed.
    ///
    /// # Errors
    /// [`StoreError::NotFound`] for an unknown activity or project; backend failures.
    pub fn set_activity_project(
        &mut self,
        activity: ActivityId,
        project: ProjectId,
        at: DateTime<Utc>,
    ) -> Result<(), StoreError> {
        write(&mut self.conn, self.options, |tx| {
            let exists = |sql: &str, id: i64| -> Result<bool, StoreError> {
                tx.query_row(sql, [id], |_| Ok(()))
                    .map(|()| true)
                    .or_else(|err| match err {
                        rusqlite::Error::QueryReturnedNoRows => Ok(false),
                        other => Err(map_err(other)),
                    })
            };
            if !exists("SELECT 1 FROM activities WHERE id = ?1", activity.0)? {
                return Err(StoreError::NotFound {
                    entity: "activity",
                    id: activity.0,
                });
            }
            if !exists("SELECT 1 FROM projects WHERE id = ?1", project.0)? {
                return Err(StoreError::NotFound {
                    entity: "project",
                    id: project.0,
                });
            }
            tx.execute(
                "INSERT INTO activity_project_overrides (activity_id, project_id, created_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT (activity_id) DO UPDATE SET
                     project_id = excluded.project_id, created_at = excluded.created_at",
                params![activity.0, project.0, to_millis(at)],
            )
            .map_err(map_err)?;
            Ok(())
        })
    }

    /// Removes a manual assignment; the activity is resolved by the other rules again.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure.
    pub fn clear_activity_project(&mut self, activity: ActivityId) -> Result<(), StoreError> {
        write(&mut self.conn, self.options, |tx| {
            tx.execute(
                "DELETE FROM activity_project_overrides WHERE activity_id = ?1",
                [activity.0],
            )
            .map_err(map_err)?;
            Ok(())
        })
    }
}
