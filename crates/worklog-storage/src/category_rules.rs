//! Activity category rules (ADR-0018, migration 0008): configuration only. Categories
//! are computed when read from these rules; nothing about an activity is stored, and
//! activity rows are never touched.

use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use thiserror::Error;
use worklog_core::StoreError;
use worklog_correlation::{
    ActivityCategory, CategoryClassifier, CategoryPattern, CategoryRule, CategoryRuleError,
    CategoryRuleId, RuleMatchKind, RuleOrigin, STARTER_RULES,
};

use crate::connection::{map_err, write};
use crate::convert::to_millis;
use crate::store::SqliteStore;

/// Why a rule change was refused.
#[derive(Debug, Error)]
pub enum CategoryRuleStoreError {
    /// The pattern or category is not usable.
    #[error(transparent)]
    Invalid(#[from] CategoryRuleError),
    /// A rule with the same application or keyword exists.
    #[error("a rule for \"{0}\" already exists")]
    Duplicate(String),
    /// The rule does not exist (it may have been removed meanwhile).
    #[error("the rule no longer exists")]
    NotFound,
    /// Backend failure.
    #[error(transparent)]
    Store(#[from] StoreError),
}

const SELECT: &str = "SELECT id, match_kind, pattern, category, enabled, origin
                      FROM activity_category_rules";

fn invalid(what: &str) -> StoreError {
    StoreError::InvalidData(format!("activity_category_rules: {what}"))
}

pub(crate) fn rules(conn: &Connection) -> Result<Vec<CategoryRule>, StoreError> {
    let mut stmt = conn
        .prepare(&format!("{SELECT} ORDER BY id"))
        .map_err(map_err)?;
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, bool>(4)?,
                row.get::<_, String>(5)?,
            ))
        })
        .map_err(map_err)?;
    let mut out = Vec::new();
    for row in rows {
        let (id, kind, pattern, category, enabled, origin) = row.map_err(map_err)?;
        let kind = RuleMatchKind::parse(&kind).ok_or_else(|| invalid("match_kind"))?;
        out.push(CategoryRule {
            id: CategoryRuleId(id),
            pattern: CategoryPattern::new(kind, &pattern).map_err(|_| invalid("pattern"))?,
            category: ActivityCategory::parse(&category)
                .filter(|c| c.is_rule_target())
                .ok_or_else(|| invalid("category"))?,
            enabled,
            origin: RuleOrigin::parse(&origin).ok_or_else(|| invalid("origin"))?,
        });
    }
    Ok(out)
}

fn key_exists(tx: &Transaction<'_>, pattern: &CategoryPattern) -> Result<bool, StoreError> {
    tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM activity_category_rules
         WHERE match_kind = ?1 AND match_key = ?2)",
        params![pattern.kind().as_str(), pattern.key()],
        |row| row.get(0),
    )
    .map_err(map_err)
}

fn rule_write<T>(
    store: &mut SqliteStore,
    mut op: impl FnMut(&Transaction<'_>) -> Result<T, CategoryRuleStoreError>,
) -> Result<T, CategoryRuleStoreError> {
    let options = store.options;
    write(&mut store.conn, options, |tx| match op(tx) {
        Ok(value) => Ok(Ok(value)),
        Err(CategoryRuleStoreError::Store(err)) => Err(err),
        Err(other) => Ok(Err(other)),
    })?
}

fn starter_patterns() -> impl Iterator<Item = (CategoryPattern, ActivityCategory)> {
    STARTER_RULES.iter().filter_map(|rule| {
        CategoryPattern::new(rule.kind, rule.pattern)
            .ok()
            .map(|pattern| (pattern, rule.category))
    })
}

impl SqliteStore {
    /// Every category rule, oldest first.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure or invalid stored data.
    pub fn category_rules(&self) -> Result<Vec<CategoryRule>, StoreError> {
        rules(&self.conn)
    }

    /// A classifier of the enabled rules.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure or invalid stored data.
    pub fn category_classifier(&self) -> Result<CategoryClassifier, StoreError> {
        Ok(CategoryClassifier::new(&rules(&self.conn)?))
    }

    /// Adds a rule you wrote, switched on.
    ///
    /// # Errors
    /// [`CategoryRuleStoreError::Invalid`] for `unclassified`,
    /// [`CategoryRuleStoreError::Duplicate`] when a rule for the same application or
    /// keyword exists; backend failures.
    pub fn add_category_rule(
        &mut self,
        pattern: &CategoryPattern,
        category: ActivityCategory,
        at: DateTime<Utc>,
    ) -> Result<CategoryRuleId, CategoryRuleStoreError> {
        if !category.is_rule_target() {
            return Err(CategoryRuleError::InvalidCategory.into());
        }
        rule_write(self, |tx| {
            if key_exists(tx, pattern)? {
                return Err(CategoryRuleStoreError::Duplicate(
                    pattern.value().to_owned(),
                ));
            }
            tx.execute(
                "INSERT INTO activity_category_rules
                     (match_kind, pattern, match_key, category, enabled, origin,
                      created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, 1, 'user', ?5, ?5)",
                params![
                    pattern.kind().as_str(),
                    pattern.value(),
                    pattern.key(),
                    category.as_str(),
                    to_millis(at)
                ],
            )
            .map_err(map_err)?;
            Ok(CategoryRuleId(tx.last_insert_rowid()))
        })
    }

    /// Switches a rule on or off.
    ///
    /// # Errors
    /// [`CategoryRuleStoreError::NotFound`]; backend failures.
    pub fn set_category_rule_enabled(
        &mut self,
        id: CategoryRuleId,
        enabled: bool,
        at: DateTime<Utc>,
    ) -> Result<(), CategoryRuleStoreError> {
        rule_write(self, |tx| {
            let changed = tx
                .execute(
                    "UPDATE activity_category_rules SET enabled = ?2, updated_at = ?3
                     WHERE id = ?1",
                    params![id.0, enabled, to_millis(at)],
                )
                .map_err(map_err)?;
            if changed == 0 {
                return Err(CategoryRuleStoreError::NotFound);
            }
            Ok(())
        })
    }

    /// Changes the category a rule suggests.
    ///
    /// # Errors
    /// [`CategoryRuleStoreError::Invalid`] for `unclassified`,
    /// [`CategoryRuleStoreError::NotFound`]; backend failures.
    pub fn set_category_rule_category(
        &mut self,
        id: CategoryRuleId,
        category: ActivityCategory,
        at: DateTime<Utc>,
    ) -> Result<(), CategoryRuleStoreError> {
        if !category.is_rule_target() {
            return Err(CategoryRuleError::InvalidCategory.into());
        }
        rule_write(self, |tx| {
            let changed = tx
                .execute(
                    "UPDATE activity_category_rules SET category = ?2, updated_at = ?3
                     WHERE id = ?1",
                    params![id.0, category.as_str(), to_millis(at)],
                )
                .map_err(map_err)?;
            if changed == 0 {
                return Err(CategoryRuleStoreError::NotFound);
            }
            Ok(())
        })
    }

    /// Removes a rule.
    ///
    /// # Errors
    /// [`CategoryRuleStoreError::NotFound`]; backend failures.
    pub fn remove_category_rule(
        &mut self,
        id: CategoryRuleId,
    ) -> Result<(), CategoryRuleStoreError> {
        rule_write(self, |tx| {
            let changed = tx
                .execute("DELETE FROM activity_category_rules WHERE id = ?1", [id.0])
                .map_err(map_err)?;
            if changed == 0 {
                return Err(CategoryRuleStoreError::NotFound);
            }
            Ok(())
        })
    }

    /// Starter rules not yet added (by application or keyword, whatever their category).
    ///
    /// # Errors
    /// [`StoreError`] on backend failure.
    pub fn missing_starter_category_rules(&self) -> Result<usize, StoreError> {
        let mut missing = 0;
        for (pattern, _) in starter_patterns() {
            let exists: Option<i64> = self
                .conn
                .query_row(
                    "SELECT 1 FROM activity_category_rules
                     WHERE match_kind = ?1 AND match_key = ?2",
                    params![pattern.kind().as_str(), pattern.key()],
                    |row| row.get(0),
                )
                .optional()
                .map_err(map_err)?;
            if exists.is_none() {
                missing += 1;
            }
        }
        Ok(missing)
    }

    /// Adds the starter rules you do not have yet, **switched off**. A rule you already
    /// have for the same application or keyword is left as it is. Returns how many were
    /// added.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure.
    pub fn add_starter_category_rules(&mut self, at: DateTime<Utc>) -> Result<usize, StoreError> {
        write(&mut self.conn, self.options, |tx| {
            let mut added = 0;
            for (pattern, category) in starter_patterns() {
                added += tx
                    .execute(
                        "INSERT INTO activity_category_rules
                             (match_kind, pattern, match_key, category, enabled, origin,
                              created_at, updated_at)
                         VALUES (?1, ?2, ?3, ?4, 0, 'starter', ?5, ?5)
                         ON CONFLICT (match_kind, match_key) DO NOTHING",
                        params![
                            pattern.kind().as_str(),
                            pattern.value(),
                            pattern.key(),
                            category.as_str(),
                            to_millis(at)
                        ],
                    )
                    .map_err(map_err)?;
            }
            Ok(added)
        })
    }
}
