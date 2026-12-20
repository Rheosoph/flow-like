//! Headless bot turns on the server. Every message that wakes a bot queues a `BotTurn` row in
//! the transaction that wrote it ([`ledger`]); the bot's host claims it with a lease and answers
//! as the bot. This module is the server's own host: a resident worker on the long-running
//! backends, an enqueue-only `HostedWork::BotTurn` on AWS, and [`recover`] for what no host is
//! looking after. Desktop and device hosts claim through `routes/bots/turns.rs`.

pub(crate) mod approvals;
pub(crate) mod authorization;
pub(crate) mod calendar_sync;
pub(crate) mod calendar_tasks;
pub(crate) mod cap;
mod decision;
pub(crate) mod decision_wait;
mod event_decision;
pub(crate) mod history;
pub(crate) mod interactive;
pub(crate) mod ledger;
pub(crate) mod memory;
mod monitor_baseline;
pub(crate) mod notes;
pub(crate) mod place_tasks;
pub(crate) mod recovery;
mod reply_stream;
mod room_updates;
mod stranded;
pub(crate) mod taint;
pub(crate) mod talk;
pub(crate) mod task_authority;
pub(crate) mod task_schedules;
pub(crate) mod tasks;
pub(crate) mod team_gate;
pub(crate) mod teams;
pub(crate) mod worker;

#[cfg(test)]
mod approvals_tests;
#[cfg(test)]
mod cancel_tests;
#[cfg(test)]
mod cap_tests;
#[cfg(all(test, feature = "db-chaos"))]
mod chaos_tests;
#[cfg(test)]
mod device_e2e_tests;
#[cfg(test)]
mod device_tests;
#[cfg(test)]
mod fixture;
#[cfg(test)]
mod interactive_tests;
#[cfg(test)]
mod ledger_tests;
#[cfg(test)]
mod memory_tests;
#[cfg(test)]
mod recovery_tests;
#[cfg(test)]
mod stranded_tests;
#[cfg(test)]
mod talk_tests;
#[cfg(test)]
mod task_authority_tests;
#[cfg(test)]
mod tasks_tests;
#[cfg(test)]
mod worker_tests;

pub use ledger::Recovered;
pub(crate) use ledger::{chain_of, enqueue_in};
pub use worker::{WorkerConfig, spawn_worker};

use crate::{
    entity::{bot, bot_turn},
    error::ApiError,
    routes::{
        chat::hosted_worker,
        inbox::{delivery::BotRecipient, now_millis},
    },
    state::AppState,
};
use chrono::Duration;
use flow_like_types::{
    bot::BotLocation,
    bot_turn::{STORED_DEVICE, STORED_QUEUED, STORED_SERVER, TurnHostKind, turn_id},
    tokio::sync::Notify,
};
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QuerySelect};

static KICK: Notify = Notify::const_new();

/// Wakes the resident worker; a kick before it waits is not lost.
pub(crate) fn kick() {
    KICK.notify_one();
}

/// Run by a hosted worker invocation: drives the turn and what queued behind it.
pub(crate) async fn run_hosted(state: &AppState, turn_id: &str) {
    worker::run_hosted(state, turn_id).await;
}

/// Starts the server's host on the turns a committed send queued for `recipients`: wakes the
/// resident worker, and on AWS enqueues a hosted worker invocation per queued turn. Never fails
/// the send; what it misses, [`recover`] picks up.
pub(crate) async fn dispatch(state: &AppState, recipients: &[BotRecipient]) {
    let ids = recipients
        .iter()
        .filter(|recipient| recipient.location == BotLocation::Server)
        .map(|recipient| turn_id(&recipient.bot_id, &recipient.trigger_message_id))
        .collect();
    let devices = recipients
        .iter()
        .filter(|recipient| recipient.location == BotLocation::Device)
        .filter_map(|recipient| recipient.device_id.clone());
    futures::join!(ring_devices(state, devices), dispatch_turns(state, ids));
}

/// [`dispatch`] for turns named by id: queued server turns start, the devices of queued device
/// turns are rung; anything else is left alone.
pub(crate) async fn dispatch_turns(state: &AppState, ids: Vec<String>) {
    if ids.is_empty() {
        return;
    }
    kick();
    let kinds: Vec<&str> = [
        hosted_worker::enabled().then_some(STORED_SERVER),
        state.channels.pushes().then_some(STORED_DEVICE),
    ]
    .into_iter()
    .flatten()
    .collect();
    if kinds.is_empty() {
        return;
    }
    let queued = bot_turn::Entity::find()
        .filter(bot_turn::Column::Id.is_in(ids))
        .filter(bot_turn::Column::HostKind.is_in(kinds))
        .filter(bot_turn::Column::Status.eq(STORED_QUEUED))
        .all(&state.db)
        .await;
    let turns = match queued {
        Ok(turns) => turns,
        Err(error) => {
            tracing::warn!(%error, "Bot turns not dispatched");
            return;
        }
    };
    let (server, device): (Vec<_>, Vec<_>) = turns
        .into_iter()
        .partition(|turn| turn.host_kind == STORED_SERVER);
    futures::join!(
        enqueue_hosted(state, server.iter().map(|turn| turn.id.as_str())),
        ring_bot_devices(state, device.into_iter().map(|turn| turn.bot_id).collect()),
    );
}

/// Rings the doorbell of the devices hosting `bot_ids`. Best effort, like every wakeup.
async fn ring_bot_devices(state: &AppState, bot_ids: Vec<String>) {
    if bot_ids.is_empty() {
        return;
    }
    let devices = bot::Entity::find()
        .select_only()
        .column(bot::Column::DeviceId)
        .filter(bot::Column::Id.is_in(bot_ids))
        .into_tuple::<Option<String>>()
        .all(&state.db)
        .await;
    match devices {
        Ok(devices) => ring_devices(state, devices.into_iter().flatten()).await,
        Err(error) => tracing::warn!(%error, "Devices of queued bot turns were not woken"),
    }
}

/// Each device once: its own authenticated poll fetches what is waiting.
async fn ring_devices(state: &AppState, devices: impl Iterator<Item = String>) {
    if !state.channels.pushes() {
        return;
    }
    let devices: std::collections::BTreeSet<String> = devices.collect();
    futures::future::join_all(
        devices
            .iter()
            .map(|device| state.channels.publish_device_wakeup(device)),
    )
    .await;
}

async fn enqueue_hosted<'a>(state: &AppState, ids: impl Iterator<Item = &'a str>) {
    for id in ids {
        if let Err(error) = hosted_worker::enqueue_bot_turn(state, id).await {
            tracing::warn!(%error, turn_id = %id, "Bot turn not enqueued for the hosted worker");
        }
    }
}

/// Turns the hosted worker was asked for and never claimed: queued server turns idle for this
/// long are enqueued again.
const REDISPATCH_AFTER_SECS: i64 = 30;
const REDISPATCH_BATCH: u64 = 20;

/// Ends or re-queues what no host looks after (see [`ledger::recover_in`]) and, on AWS, asks the
/// hosted worker again for server turns that sat queued.
pub async fn recover(state: &AppState) -> Result<Recovered, ApiError> {
    let now = now_millis();
    if let Err(error) = tasks::fire_due(state).await {
        tracing::warn!(%error, "Bot task sweep incomplete");
    }
    let recovered = state
        .transaction(|txn| Box::pin(async move { ledger::recover_in(txn, now).await }))
        .await?;
    stranded::tell(state, &recovered.stranded, now).await;
    if let Err(error) = decision_wait::cleanup(&state.db, now).await {
        tracing::warn!(%error, "Bot participant wait cleanup failed");
    }
    match ledger::hand_back_in(&state.db, now).await {
        Ok(handed_back) if !handed_back.is_empty() => {
            tracing::info!(
                turns = handed_back.len(),
                "Bot turns no desktop claimed went back to the server"
            );
            dispatch_turns(state, handed_back).await;
        }
        Ok(_) => {}
        Err(error) => {
            tracing::warn!(%error, "Bot turns handed off to a desktop were not taken back")
        }
    }
    match crate::devices::bots_removed::fail_orphaned(state).await {
        Ok(0) => {}
        Ok(ended) => tracing::info!(turns = ended, "Bot turns of removed devices ended"),
        Err(error) => tracing::warn!(%error, "Bot turns of removed devices were not ended"),
    }
    if let Err(error) = talk::expire_asks(state, now).await {
        tracing::warn!(%error, "Bot talk: lapsed questions were not ended");
    }
    match approvals::expire(state, now).await {
        Ok(expired) if expired != approvals::Expired::default() => tracing::info!(
            turns = expired.turns,
            tokens = expired.tokens,
            grants = expired.grants,
            "Bot turn approvals expired"
        ),
        Ok(_) => {}
        Err(error) => tracing::warn!(%error, "Bot turn approval expiry failed"),
    }
    if recovered != Recovered::default() {
        tracing::info!(
            cancelled = recovered.cancelled,
            expired = recovered.expired,
            requeued = recovered.requeued,
            lost = recovered.lost,
            "Bot turn recovery changed turns"
        );
    }
    if hosted_worker::enabled() {
        let idle =
            ledger::queued_heads(&state.db, None, TurnHostKind::Server, now, REDISPATCH_BATCH)
                .await?;
        let cutoff = now - Duration::seconds(REDISPATCH_AFTER_SECS);
        enqueue_hosted(
            state,
            idle.iter()
                .filter(|(turn, _)| turn.updated_at <= cutoff)
                .map(|(turn, _)| turn.id.as_str()),
        )
        .await;
    } else {
        kick();
    }
    crate::routes::bots::live_activities::sweep(state).await;
    calendar_sync::sync_due_logged(state).await;
    Ok(recovered)
}
