//! The database side of execution tiers: choosing a tier for a dispatch, learning from finished
//! runs and retrying a run that ran out of memory on the next tier.

use std::time::Duration;

use flow_like::flow::event::Event;
use flow_like_storage::Path;
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
    sea_query::OnConflict,
};

use super::run_summary::RunSummary;
use super::tier::{
    Profile, RunOutcome, RunSample, TierChange, TierInputs, TierSelection, TierTable, select_tier,
};
use crate::{
    entity::{event_execution_profile, execution_run, sea_orm_active_enums::RunStatus},
    error::{ApiError, QuotaLimitDetails},
    state::AppState,
};

pub const MEMORY_EXHAUSTED_PREFIX: &str = "Memory exhausted";

pub fn table(state: &AppState) -> TierTable {
    TierTable::new(state.platform_config.execution_tiers.clone())
}

/// The largest tier the app's payer may use; every tier while quotas only shadow.
pub async fn plan_cap(
    state: &AppState,
    user_id: &str,
    app_id: &str,
) -> Result<(String, String), ApiError> {
    if !crate::quota::enforcing() {
        let largest = table(state).ids().last().unwrap_or_default().to_string();
        return Ok(("shadow".to_string(), largest));
    }
    let payer = crate::quota::resolve_payer(state, Some(user_id), Some(app_id)).await?;
    let (plan, tier) = crate::quota::payer_plan(state, &payer).await?;
    Ok((plan, tier.execution_tier))
}

fn hint_cache() -> &'static moka::future::Cache<String, bool> {
    static CACHE: std::sync::OnceLock<moka::future::Cache<String, bool>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(|| {
        moka::future::Cache::builder()
            .max_capacity(5_000)
            .time_to_live(Duration::from_secs(600))
            .build()
    })
}

/// Whether the board has a node from a memory-heavy category. A board that cannot be read counts as light.
pub async fn board_is_heavy(
    state: &AppState,
    app_id: &str,
    board_id: &str,
    version: Option<(u32, u32, u32)>,
) -> bool {
    let key = format!("{app_id}/{board_id}/{version:?}");
    hint_cache()
        .get_with(key, async {
            let root = Path::from("apps").join(app_id.to_string());
            flow_like::flow::board::Board::load_proto_with_meta(
                state.meta_bucket.as_generic(),
                &root,
                board_id,
                version,
            )
            .await
            .map(|(proto, _)| {
                proto
                    .nodes
                    .values()
                    .any(|node| super::tier::is_heavy_category(&node.category))
            })
            .unwrap_or(false)
        })
        .await
}

pub fn parse_profile(model: &event_execution_profile::Model) -> Profile {
    let stored: StoredRuns = model
        .recent_runs
        .clone()
        .and_then(|value| serde_json::from_value(value).ok())
        .unwrap_or_default();
    Profile {
        learned_tier: model.learned_tier.clone(),
        recent: stored.runs,
        ok_streak: u32::try_from(model.ok_streak).unwrap_or(0),
        hold_until: model.hold_until.map(Into::into),
        baseline_ms: stored.baseline_ms,
        runs_since_step_down: stored.runs_since_step_down,
    }
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct StoredRuns {
    #[serde(default)]
    runs: Vec<RunSample>,
    #[serde(default)]
    baseline_ms: Option<u64>,
    #[serde(default)]
    runs_since_step_down: u32,
}

pub async fn load_profile(state: &AppState, event_id: &str) -> Result<Option<Profile>, ApiError> {
    Ok(event_execution_profile::Entity::find_by_id(event_id)
        .one(&state.db)
        .await?
        .map(|model| parse_profile(&model)))
}

async fn save_profile(
    state: &AppState,
    event_id: &str,
    app_id: &str,
    profile: &Profile,
    reason: Option<&str>,
    changed: bool,
) -> Result<(), ApiError> {
    let stored = StoredRuns {
        runs: profile.recent.clone(),
        baseline_ms: profile.baseline_ms,
        runs_since_step_down: profile.runs_since_step_down,
    };
    let now = chrono::Utc::now().fixed_offset();
    let mut row = event_execution_profile::ActiveModel {
        id: Set(event_id.to_string()),
        app_id: Set(app_id.to_string()),
        learned_tier: Set(profile.learned_tier.clone()),
        recent_runs: Set(serde_json::to_value(stored).ok()),
        ok_streak: Set(i32::try_from(profile.ok_streak).unwrap_or(i32::MAX)),
        hold_until: Set(profile.hold_until.map(|until| until.fixed_offset())),
        updated_at: Set(now),
        ..Default::default()
    };
    let mut update = vec![
        event_execution_profile::Column::LearnedTier,
        event_execution_profile::Column::RecentRuns,
        event_execution_profile::Column::OkStreak,
        event_execution_profile::Column::HoldUntil,
        event_execution_profile::Column::UpdatedAt,
    ];
    if changed {
        row.last_change_at = Set(Some(now));
        row.last_reason = Set(reason.map(str::to_string));
        update.push(event_execution_profile::Column::LastChangeAt);
        update.push(event_execution_profile::Column::LastReason);
    }
    event_execution_profile::Entity::insert(row)
        .on_conflict(
            OnConflict::column(event_execution_profile::Column::Id)
                .update_columns(update)
                .to_owned(),
        )
        .exec(&state.db)
        .await?;
    Ok(())
}

/// The tier a dispatch should use, or `None` when the request has no event to learn from and no
/// tier to apply. `override_tier` pins a retry's tier.
pub async fn select_for_dispatch(
    state: &AppState,
    app_id: &str,
    board_id: &str,
    board_version: Option<(u32, u32, u32)>,
    user_id: &str,
    event_json: Option<&str>,
    override_tier: Option<&str>,
) -> Result<TierSelection, ApiError> {
    let table = table(state);
    let event = event_json.and_then(|json| serde_json::from_str::<Event>(json).ok());
    let (_, cap) = plan_cap(state, user_id, app_id).await?;
    let learned = match &event {
        Some(event) => load_profile(state, &event.id).await?,
        None => None,
    };
    let event_tier = override_tier.or(event
        .as_ref()
        .and_then(|event| event.execution_tier.as_deref()));
    let learned_tier = learned.as_ref().and_then(|profile| profile.learned());
    let heavy_hint = event_tier.is_none()
        && learned_tier.is_none()
        && board_is_heavy(state, app_id, board_id, board_version).await;
    select_tier(
        &table,
        &TierInputs {
            event_tier,
            learned_tier,
            heavy_hint,
            plan_cap: &cap,
        },
    )
    .ok_or_else(|| ApiError::internal("the hub defines no execution tiers"))
}

/// The largest memory peak among the recent runs of the event in `event_json`, if any was measured.
pub async fn learned_peak_mb(state: &AppState, event_json: Option<&str>) -> Option<u32> {
    let event = serde_json::from_str::<Event>(event_json?).ok()?;
    let profile = load_profile(state, &event.id).await.ok()??;
    profile.recent.iter().filter_map(|run| run.peak_mb).max()
}

pub async fn stamp_run(
    state: &AppState,
    run_id: &str,
    tier: Option<&str>,
    memory_mb: Option<u32>,
    host: Option<&str>,
) {
    let result = execution_run::Entity::update_many()
        .set(execution_run::ActiveModel {
            execution_tier: Set(tier.map(str::to_string)),
            memory_limit_mb: Set(memory_mb.and_then(|mb| i32::try_from(mb).ok())),
            host_kind: Set(host.map(str::to_string)),
            ..Default::default()
        })
        .filter(execution_run::Column::Id.eq(run_id))
        .exec(&state.db)
        .await;
    if let Err(error) = result {
        tracing::warn!(run_id, %error, "Failed to record the run's instance size");
    }
}

pub fn outcome_of(summary: &RunSummary, status_ok: bool, error: Option<&str>) -> RunOutcome {
    let exhausted = summary.memory_exhausted == Some(true)
        || error.is_some_and(|error| error.starts_with(MEMORY_EXHAUSTED_PREFIX));
    if exhausted {
        RunOutcome::MemoryExhausted
    } else if status_ok {
        RunOutcome::Succeeded
    } else {
        RunOutcome::Failed
    }
}

fn plan_limit_error(
    plan: &str,
    payer_id: &str,
    cap: &str,
    wanted: &str,
    table: &TierTable,
) -> ApiError {
    ApiError::quota_exceeded(QuotaLimitDetails {
        resource: "execution_tier".into(),
        scope: "user".into(),
        payer_id: payer_id.to_string(),
        plan: plan.to_string(),
        used: i64::from(table.memory_mb(cap).unwrap_or(0)),
        reserved: 0,
        requested: i64::from(table.memory_mb(wanted).unwrap_or(0)),
        limit: i64::from(table.memory_mb(cap).unwrap_or(0)),
        unit: "megabytes".into(),
        period_end: None,
        actions: vec!["upgrade".into()],
        required_model_tier: None,
    })
}

/// Learns from a finished run of an event and, when it ran out of memory, retries it once on the next tier.
pub async fn on_terminal(
    state: &AppState,
    run_id: &str,
    app_id: &str,
    user_id: &str,
    summary: &RunSummary,
    status_ok: bool,
    error: Option<&str>,
) -> Result<(), ApiError> {
    let Some(run) = execution_run::Entity::find_by_id(run_id)
        .one(&state.db)
        .await?
    else {
        return Ok(());
    };
    let (Some(event_id), Some(tier)) = (run.event_id.clone(), run.execution_tier.clone()) else {
        return Ok(());
    };
    if run.tier_change.is_some() || run.retried_as_run_id.is_some() {
        return Ok(());
    }
    let table = table(state);
    let outcome = outcome_of(summary, status_ok, error);
    let peak = summary
        .memory_peak_mb
        .or(run.memory_peak_mb.and_then(|mb| u32::try_from(mb).ok()));
    let duration_ms = run
        .started_at
        .zip(run.completed_at)
        .map(|(start, end)| (end - start).num_milliseconds().max(0) as u64)
        .unwrap_or(0);
    let mut profile = load_profile(state, &event_id).await?.unwrap_or_default();
    if profile
        .recent
        .iter()
        .any(|sample| sample.run_id.as_deref() == Some(run_id))
    {
        return Ok(());
    }
    let change = profile.record(
        &table,
        RunSample {
            run_id: Some(run_id.to_string()),
            tier: tier.clone(),
            peak_mb: peak,
            duration_ms,
            ok: outcome == RunOutcome::Succeeded,
        },
        outcome,
        chrono::Utc::now(),
    );
    save_profile(
        state,
        &event_id,
        app_id,
        &profile,
        change
            .as_ref()
            .map(|change| format!("{:?}", change.kind))
            .as_deref(),
        change.is_some(),
    )
    .await?;

    let mut change = change;
    if outcome == RunOutcome::MemoryExhausted && run.retry_of_run_id.is_none() {
        change = retry_or_refuse(state, &run, user_id, &table, change).await;
    }
    if let Some(change) = &change {
        store_change(state, run_id, change).await;
    }
    Ok(())
}

async fn retry_or_refuse(
    state: &AppState,
    run: &execution_run::Model,
    user_id: &str,
    table: &TierTable,
    change: Option<TierChange>,
) -> Option<TierChange> {
    let tier = run.execution_tier.as_deref()?;
    let next = table.next_up(tier)?.to_string();
    let cap = plan_cap(state, user_id, &run.app_id).await;
    let allowed = cap.as_ref().is_ok_and(|(_, cap)| {
        matches!((table.rank(&next), table.rank(cap)), (Some(rank), Some(cap_rank)) if rank <= cap_rank)
    });
    if !allowed {
        if let Ok((plan, cap)) = cap {
            let message = format!(
                "{MEMORY_EXHAUSTED_PREFIX} on {tier}: this run needs more memory than the {plan} plan allows ({}). Upgrade the plan to run it on a larger instance.",
                error_limit_label(table, &cap)
            );
            let _ = execution_run::Entity::update_many()
                .set(execution_run::ActiveModel {
                    error_message: Set(Some(message)),
                    ..Default::default()
                })
                .filter(execution_run::Column::Id.eq(run.id.as_str()))
                .exec(&state.db)
                .await;
        }
        return change;
    }
    match state.dispatcher.retry_on_tier(state, run, &next).await {
        Ok(retry_run_id) => {
            let mut change = change.unwrap_or_else(|| TierChange {
                kind: super::tier::ChangeKind::OomRetry,
                from: tier.to_string(),
                to: next.clone(),
                peak_mb: None,
                runs: None,
                retry_run_id: None,
            });
            change.retry_run_id = Some(retry_run_id.clone());
            let _ = execution_run::Entity::update_many()
                .set(execution_run::ActiveModel {
                    retried_as_run_id: Set(Some(retry_run_id)),
                    ..Default::default()
                })
                .filter(execution_run::Column::Id.eq(run.id.as_str()))
                .exec(&state.db)
                .await;
            Some(change)
        }
        Err(error) => {
            tracing::warn!(run_id = %run.id, %error, "Retry on the next instance size could not be dispatched");
            change
        }
    }
}

fn error_limit_label(table: &TierTable, cap: &str) -> String {
    table
        .memory_mb(cap)
        .map(|mb| format!("{cap}, {} MB", mb))
        .unwrap_or_else(|| cap.to_string())
}

async fn store_change(state: &AppState, run_id: &str, change: &TierChange) {
    let result = execution_run::Entity::update_many()
        .set(execution_run::ActiveModel {
            tier_change: Set(serde_json::to_value(change).ok()),
            ..Default::default()
        })
        .filter(execution_run::Column::Id.eq(run_id))
        .exec(&state.db)
        .await;
    if let Err(error) = result {
        tracing::warn!(run_id, %error, "Failed to record the tier change");
    }
}

/// A fresh, unstarted copy of `run` for its retry.
pub fn retry_row(run: &execution_run::Model, new_id: &str) -> execution_run::ActiveModel {
    let mut row = run.clone().into_active_model().reset_all();
    let now = chrono::Utc::now().fixed_offset();
    row.id = Set(new_id.to_string());
    row.status = Set(RunStatus::Pending);
    row.progress = Set(0);
    row.error_message = Set(None);
    row.current_step = Set(None);
    row.started_at = Set(None);
    row.completed_at = Set(None);
    row.log_level = Set(0);
    row.nodes = Set(None);
    row.logs_count = Set(None);
    row.logs_not_kept = Set(None);
    row.execution_tier = Set(None);
    row.host_kind = Set(None);
    row.memory_peak_mb = Set(None);
    row.memory_limit_mb = Set(None);
    row.memory_exhausted = Set(None);
    row.retry_of_run_id = Set(Some(run.id.clone()));
    row.retried_as_run_id = Set(None);
    row.tier_change = Set(None);
    row.created_at = Set(now);
    row.updated_at = Set(now);
    row
}

/// Rejects an event whose chosen instance size does not exist or exceeds what the app's plan allows.
pub async fn ensure_event_tier_allowed(
    state: &AppState,
    app_id: &str,
    event: &Event,
) -> Result<(), ApiError> {
    let Some(tier) = event
        .execution_tier
        .as_deref()
        .filter(|tier| !tier.is_empty())
    else {
        return Ok(());
    };
    let table = table(state);
    let Some(rank) = table.rank(tier) else {
        return Err(ApiError::bad_request(format!(
            "Unknown instance size \"{tier}\""
        )));
    };
    if !crate::quota::enforcing() {
        return Ok(());
    }
    let payer = crate::quota::resolve_payer(state, None, Some(app_id)).await?;
    let (plan, plan_tier) = crate::quota::payer_plan(state, &payer).await?;
    let cap = plan_tier.execution_tier;
    if table.rank(&cap).is_some_and(|cap_rank| rank > cap_rank) {
        return Err(plan_limit_error(&plan, &payer, &cap, tier, &table));
    }
    Ok(())
}

/// Closes a retry row whose dispatch failed so it is not left pending.
pub async fn fail_retry(state: &AppState, run_id: &str, reason: &str) -> Result<(), ApiError> {
    execution_run::Entity::update_many()
        .set(execution_run::ActiveModel {
            status: Set(RunStatus::Failed),
            error_message: Set(Some(reason.to_string())),
            completed_at: Set(Some(chrono::Utc::now().fixed_offset())),
            ..Default::default()
        })
        .filter(execution_run::Column::Id.eq(run_id))
        .exec(&state.db)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_exhaustion_is_recognised_from_the_summary_or_the_error() {
        let flagged = RunSummary {
            memory_exhausted: Some(true),
            ..Default::default()
        };
        assert_eq!(
            outcome_of(&flagged, false, None),
            RunOutcome::MemoryExhausted
        );
        assert_eq!(
            outcome_of(
                &RunSummary::default(),
                false,
                Some("Memory exhausted: 1900 MB of 2048 MB")
            ),
            RunOutcome::MemoryExhausted
        );
        assert_eq!(
            outcome_of(&RunSummary::default(), true, None),
            RunOutcome::Succeeded
        );
        assert_eq!(
            outcome_of(&RunSummary::default(), false, Some("boom")),
            RunOutcome::Failed
        );
    }

    #[test]
    fn the_plan_limit_error_is_the_quota_error_of_the_upgrade_dialog() {
        let table = TierTable::new(flow_like::hub::default_execution_tiers());
        let error = plan_limit_error("FREE", "user-1", "micro", "small", &table);
        assert_eq!(error.status(), axum::http::StatusCode::PAYMENT_REQUIRED);
    }
}
