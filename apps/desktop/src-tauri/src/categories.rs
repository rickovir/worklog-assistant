//! Activity category rules (ADR-0018, Stage 9.2): the rules you wrote, and a read-only
//! preview of how they classify one day's activity time. Categories are computed when
//! read; recorded activity and the dashboard never change.

use std::collections::BTreeMap;
use std::path::Path;

use chrono::{Local, Utc};
use serde::Serialize;
use tauri::State;
use worklog_core::{TitleState, local_day_bounds};
use worklog_correlation::{
    ActivityCategory, CategoryPattern, CategoryRule, CategoryRuleId, CategorySuggestion,
    CategoryTime, RuleMatchKind, RuleTime, build_day_ledger, classify_day,
};
use worklog_storage::{OpenMode, SqliteStore, StoreOptions};
use worklog_tracker::TrackerHandle;

use crate::commands::{blocking, gap_threshold, live_tail, open, parse_date};
use crate::error::CommandError;
use crate::state::AppState;

/// At most this many applications are listed as unclassified.
const MAX_UNCLASSIFIED_APPS: usize = 10;

/// An application with activity time no enabled rule matched.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UnclassifiedApp {
    process_name: Option<String>,
    seconds: i64,
}

/// An activity that rules of different categories matched.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConflictActivity {
    activity_id: i64,
    process_name: Option<String>,
    window_title: Option<String>,
    title_state: TitleState,
    seconds: i64,
    categories: Vec<ActivityCategory>,
    rule_ids: Vec<CategoryRuleId>,
}

/// One day's activity time by category.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CategoryDay {
    date: String,
    categories: Vec<CategoryTime>,
    conflict_seconds: i64,
    unclassified_seconds: i64,
    excluded_seconds: i64,
    activity_seconds: i64,
    idle_seconds: i64,
    rule_seconds: Vec<RuleTime>,
    conflicts: Vec<ConflictActivity>,
    unclassified_apps: Vec<UnclassifiedApp>,
}

/// The rules and the preview of one day.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CategoryRulesView {
    rules: Vec<CategoryRule>,
    missing_starter_rules: usize,
    day: CategoryDay,
}

fn seconds(ms: i64) -> i64 {
    ms / 1000
}

fn view(
    store: &SqliteStore,
    date: &str,
    tracker: &TrackerHandle,
    gap: chrono::TimeDelta,
) -> Result<CategoryRulesView, CommandError> {
    let day_date = parse_date(date)?;
    let day = local_day_bounds(day_date, &Local)
        .map_err(|err| CommandError::InvalidInput(err.to_string()))?;
    let rules = store.category_rules()?;
    let records = store.day_records(day.start, day.end)?;
    // As for the dashboard: the tracker status is read after the records.
    let live = live_tail(tracker.status());
    let ledger = build_day_ledger(day, &records, gap, live, Utc::now());
    let classified = classify_day(
        &ledger,
        &records.activities,
        &worklog_correlation::CategoryClassifier::new(&rules),
    );

    let details: BTreeMap<i64, &worklog_core::Activity> =
        records.activities.iter().map(|a| (a.id.0, a)).collect();
    let mut conflicts = Vec::new();
    let mut unclassified: BTreeMap<Option<String>, i64> = BTreeMap::new();
    for activity in &classified.activities {
        let Some(row) = details.get(&activity.activity_id.0) else {
            continue;
        };
        match &activity.suggestion {
            CategorySuggestion::Conflict { categories, rules } => {
                conflicts.push(ConflictActivity {
                    activity_id: activity.activity_id.0,
                    process_name: row.details.process_name.clone(),
                    window_title: row.details.window_title.clone(),
                    title_state: row.details.title_state,
                    seconds: seconds(activity.ms),
                    categories: categories.clone(),
                    rule_ids: rules.clone(),
                });
            }
            CategorySuggestion::Unclassified { .. }
                if row.details.title_state != TitleState::Excluded =>
            {
                *unclassified
                    .entry(row.details.process_name.clone())
                    .or_default() += activity.ms;
            }
            _ => {}
        }
    }
    let mut unclassified_apps: Vec<UnclassifiedApp> = unclassified
        .into_iter()
        .map(|(process_name, ms)| UnclassifiedApp {
            process_name,
            seconds: seconds(ms),
        })
        .collect();
    unclassified_apps.sort_by_key(|app| std::cmp::Reverse(app.seconds));
    unclassified_apps.truncate(MAX_UNCLASSIFIED_APPS);

    Ok(CategoryRulesView {
        missing_starter_rules: store.missing_starter_category_rules()?,
        rules,
        day: CategoryDay {
            date: date.to_owned(),
            categories: classified.categories,
            conflict_seconds: seconds(classified.conflict_ms),
            unclassified_seconds: seconds(classified.unclassified_ms),
            excluded_seconds: seconds(classified.excluded_ms),
            activity_seconds: seconds(classified.activity_ms),
            idle_seconds: seconds(classified.idle_ms),
            rule_seconds: classified.rules,
            conflicts,
            unclassified_apps,
        },
    })
}

async fn change<F>(
    state: &AppState,
    date: String,
    change: F,
) -> Result<CategoryRulesView, CommandError>
where
    F: FnOnce(&mut SqliteStore) -> Result<(), CommandError> + Send + 'static,
{
    parse_date(&date)?;
    let db = state.db_path.clone();
    let tracker = state.tracker.clone();
    let gap = gap_threshold(state)?;
    blocking(move || {
        let mut store = open(&db)?;
        change(&mut store)?;
        view(&store, &date, &tracker, gap)
    })
    .await
}

fn read_only(db: &Path) -> Result<SqliteStore, CommandError> {
    Ok(SqliteStore::open(
        db,
        OpenMode::ReadOnly,
        StoreOptions::default(),
    )?)
}

/// The category rules and how they classify the activity time of `date` (YYYY-MM-DD,
/// local). Read-only.
#[tauri::command]
pub async fn get_category_rules(
    state: State<'_, AppState>,
    date: String,
) -> Result<CategoryRulesView, CommandError> {
    parse_date(&date)?;
    let db = state.db_path.clone();
    let tracker = state.tracker.clone();
    let gap = gap_threshold(&state)?;
    blocking(move || view(&read_only(&db)?, &date, &tracker, gap)).await
}

/// Adds a rule: an application (`process_name`) or a title keyword (`title_keyword`)
/// that suggests `category`.
#[tauri::command]
pub async fn add_category_rule(
    state: State<'_, AppState>,
    date: String,
    kind: RuleMatchKind,
    pattern: String,
    category: ActivityCategory,
) -> Result<CategoryRulesView, CommandError> {
    let pattern = CategoryPattern::new(kind, &pattern)
        .map_err(|err| CommandError::InvalidInput(err.to_string()))?;
    change(&state, date, move |store| {
        store.add_category_rule(&pattern, category, Utc::now())?;
        Ok(())
    })
    .await
}

/// Switches a rule on or off.
#[tauri::command]
pub async fn set_category_rule_enabled(
    state: State<'_, AppState>,
    date: String,
    rule_id: i64,
    enabled: bool,
) -> Result<CategoryRulesView, CommandError> {
    change(&state, date, move |store| {
        store.set_category_rule_enabled(CategoryRuleId(rule_id), enabled, Utc::now())?;
        Ok(())
    })
    .await
}

/// Changes the category a rule suggests.
#[tauri::command]
pub async fn set_category_rule_category(
    state: State<'_, AppState>,
    date: String,
    rule_id: i64,
    category: ActivityCategory,
) -> Result<CategoryRulesView, CommandError> {
    change(&state, date, move |store| {
        store.set_category_rule_category(CategoryRuleId(rule_id), category, Utc::now())?;
        Ok(())
    })
    .await
}

/// Removes a rule.
#[tauri::command]
pub async fn remove_category_rule(
    state: State<'_, AppState>,
    date: String,
    rule_id: i64,
) -> Result<CategoryRulesView, CommandError> {
    change(&state, date, move |store| {
        store.remove_category_rule(CategoryRuleId(rule_id))?;
        Ok(())
    })
    .await
}

/// Adds the starter rules you do not have yet, switched off.
#[tauri::command]
pub async fn add_starter_category_rules(
    state: State<'_, AppState>,
    date: String,
) -> Result<CategoryRulesView, CommandError> {
    change(&state, date, move |store| {
        store.add_starter_category_rules(Utc::now())?;
        Ok(())
    })
    .await
}
