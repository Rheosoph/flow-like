//! Moves existing cron schedules to the batching queue target and the tenant-keyed minute
//! offset. Bounded pages with a stored cursor; a schedule that is already current is left alone,
//! so a pass can be repeated or interrupted at any point.

use super::service::{schedule_tenant_key, sink_types};
use crate::{
    entity::event_sink,
    error::ApiError,
    routes::app::events::db::{extract_scheduled_for, get_event_from_db_opt},
    state::AppState,
};
use flow_like_sinks::{CronSinkConfig, SchedulerBackend};
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect};
use std::time::{Duration, Instant};

const QUEUE_ENV: &str = "EVENTBRIDGE_QUEUE_ARN";
const NAMESPACE: &str = "schedule-retarget";
const CURSOR_KEY: &str = "cursor";
const DONE_KEY: &str = "done";
const PAGE: u64 = 100;
const PASS_BUDGET: Duration = Duration::from_secs(20);
const PASS_LEASE: Duration = Duration::from_secs(120);
const CURSOR_TTL: Duration = Duration::from_secs(7 * 24 * 3600);
const RESCAN_AFTER: Duration = Duration::from_secs(6 * 3600);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RetargetPass {
    pub checked: u64,
    pub moved: u64,
    pub failed: u64,
}

pub fn queue_configured() -> bool {
    std::env::var(QUEUE_ENV).is_ok_and(|arn| !arn.trim().is_empty())
}

/// One bounded step of the migration. Does nothing until the batching queue is configured.
pub async fn sweep(state: &AppState) -> Result<RetargetPass, ApiError> {
    let Some(scheduler) = state.sink_scheduler.as_ref() else {
        return Ok(RetargetPass::default());
    };
    if !queue_configured() {
        return Ok(RetargetPass::default());
    }
    let Ok(cache) = state.cache.platform().await else {
        return Ok(RetargetPass::default());
    };
    if cache
        .get::<bool>(NAMESPACE, DONE_KEY)
        .await
        .ok()
        .flatten()
        .is_some()
        || !crate::interval_lease::claim(state, NAMESPACE, PASS_LEASE).await
    {
        return Ok(RetargetPass::default());
    }

    let cursor = cache
        .get::<String>(NAMESPACE, CURSOR_KEY)
        .await
        .ok()
        .flatten();
    let mut query = event_sink::Entity::find()
        .filter(event_sink::Column::SinkType.eq(sink_types::CRON))
        .order_by_asc(event_sink::Column::Id)
        .limit(PAGE);
    if let Some(after) = cursor.as_deref() {
        query = query.filter(event_sink::Column::Id.gt(after));
    }
    let page = query.all(&state.db).await?;

    let started = Instant::now();
    let mut pass = RetargetPass::default();
    let mut last = None;
    for sink in &page {
        if started.elapsed() > PASS_BUDGET {
            break;
        }
        last = Some(sink.id.clone());
        pass.checked += 1;
        match retarget_one(state, scheduler.as_ref(), sink).await {
            Ok(true) => pass.moved += 1,
            Ok(false) => {}
            Err(error) => {
                pass.failed += 1;
                tracing::warn!(event_id = %sink.event_id, %error, "Could not move a schedule to the batching queue");
            }
        }
    }

    let finished = page.len() < PAGE as usize && last.as_ref() == page.last().map(|sink| &sink.id);
    if finished {
        let _ = cache.delete(NAMESPACE, CURSOR_KEY).await;
        let _ = cache.set(NAMESPACE, DONE_KEY, &true, RESCAN_AFTER).await;
    } else if let Some(last) = last {
        let _ = cache.set(NAMESPACE, CURSOR_KEY, &last, CURSOR_TTL).await;
    }
    Ok(pass)
}

/// Whether the schedule had to be rewritten.
async fn retarget_one(
    state: &AppState,
    scheduler: &dyn SchedulerBackend,
    sink: &event_sink::Model,
) -> flow_like_types::Result<bool> {
    let scheduled_for = get_event_from_db_opt(&state.db, &sink.event_id, &sink.app_id)
        .await?
        .and_then(|event| extract_scheduled_for(&event.config));
    if sink.cron_expression.is_none() && scheduled_for.is_none() {
        return Ok(false);
    }
    let expression = sink.cron_expression.clone().unwrap_or_default();
    let config = CronSinkConfig {
        expression: expression.clone(),
        timezone: sink
            .cron_timezone
            .clone()
            .unwrap_or_else(|| "UTC".to_string()),
        scheduled_for,
        active: sink.active,
        tenant_key: schedule_tenant_key(sink.run_as_user_id.as_deref()),
    };
    if scheduler
        .schedule_is_current(&sink.event_id, &expression, &config)
        .await?
    {
        return Ok(false);
    }
    scheduler
        .update_schedule(&sink.event_id, &expression, &config)
        .await?;
    tracing::info!(event_id = %sink.event_id, "Moved a schedule to the batching queue target");
    Ok(true)
}
