//! Event database operations
//!
//! Provides functions to sync events between the bucket (source of truth for versions)
//! and the database (fast lookup mirror).
//!
//! For older events not yet in the database, fallback functions load from the bucket
//! and sync to the database for future fast lookups.

use std::collections::HashMap;

use crate::db::{
    DEFAULT_WRITE_CHUNK, DbDialect, RetryPolicy, delete_in_batches, retry_transaction,
};
use crate::entity::{event, event_remote_auth, event_remote_registration, event_sink};
use flow_like::app::App;
use flow_like::flow::event::{
    CanaryEvent, Event as CoreEvent, EventExecutionMode, EventExposure, EventInput, EventVariant,
    ReleaseNotes,
};
use flow_like_types::{anyhow, utils::constant_time_eq};
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, Condition, ConnectionTrait,
    DatabaseConnection, DbErr, EntityTrait, QueryFilter, QueryOrder, QuerySelect,
};
use serde_json::json;
use std::sync::Arc;

// Shared with the desktop and any future restore/variant path — the
// implementations moved to core so both crates blank and restore secrets
// identically. Re-exported so every existing `super::db::` caller keeps
// compiling.
pub use flow_like::flow::event::{filter_event_secrets, preserve_event_secrets};

/// Splice the LIVE event's door secret into a restored config: the HTTP auth token of
/// api/http/webhook events, and the Discord public key or Telegram secret token of bot
/// events. `sync_sink` mirrors the sink's `auth_token` column from the config bytes —
/// clearing the token clears the column — and copies the bot secret to the sink, so
/// replaying an archived config would silently rotate every caller onto the snapshot's
/// stale key, or resurrect a revoked one. As with `preserve_event_secrets`, the live value
/// wins in both directions. A bot secret is only taken from a live event of the same type:
/// a Discord public key is no Telegram secret token.
pub fn preserve_event_config_secrets(incoming: &mut CoreEvent, existing: &CoreEvent) {
    let (key, live, restored) = match incoming.event_type.as_str() {
        "api" | "http" | "webhook" => (
            "auth_token",
            extract_http_auth_token(&existing.config),
            extract_http_auth_token(&incoming.config),
        ),
        "discord" | "telegram" => (
            "webhook_secret",
            (existing.event_type == incoming.event_type)
                .then(|| extract_webhook_secret(&existing.config))
                .flatten(),
            extract_webhook_secret(&incoming.config),
        ),
        _ => return,
    };
    let unchanged = match (live.as_deref(), restored.as_deref()) {
        (Some(live), Some(restored)) => constant_time_eq(live.as_bytes(), restored.as_bytes()),
        (None, None) => true,
        _ => false,
    };
    if !unchanged {
        set_config_key(&mut incoming.config, key, live);
    }
}

/// Set `key` of a JSON object config to `value`, or remove it for `None`. A config that
/// is not a JSON object carries no secret to fix.
fn set_config_key(config: &mut Vec<u8>, key: &str, value: Option<String>) {
    let mut parsed: serde_json::Value = if config.is_empty() {
        json!({})
    } else {
        match serde_json::from_slice(config) {
            Ok(parsed) => parsed,
            Err(_) => return,
        }
    };
    let Some(object) = parsed.as_object_mut() else {
        return;
    };
    match value {
        Some(value) => {
            object.insert(key.to_string(), json!(value));
        }
        None => {
            object.remove(key);
        }
    }
    if let Ok(bytes) = serde_json::to_vec(&parsed) {
        *config = bytes;
    }
}

pub fn filter_event_list_execution(mut event: CoreEvent) -> CoreEvent {
    event.canary = None;
    event.variants = Vec::new();
    event.variables = HashMap::new();
    event.notes = None;
    event
}

/// Remove the direct Board selector from a Page Event returned to a caller
/// that cannot use the direct Board path. The Event and Page IDs remain
/// sufficient for bootstrap and invoke-event requests.
pub fn redact_page_event_board_metadata(mut event: CoreEvent) -> CoreEvent {
    if event.default_page_id.is_some() {
        event.board_id.clear();
        event.board_version = None;
        event.node_id.clear();
    }
    event
}

const USER_FACING_EVENT_TYPES: &[&str] = &["simple_chat", "generic_form", "quick_action"];

/// Event types backing generated machinery rather than an author-managed event.
/// They are never part of the listed event set.
const HIDDEN_EVENT_TYPES: &[&str] = &["ontology_action"];

/// The route list is the same rows as the event list seen through a different
/// column, so both endpoints must hide the same events. When they disagree, a
/// caller diffing the two reads the surplus as orphaned and deletes live data.
pub fn is_listed_event_type(event_type: &str) -> bool {
    !HIDDEN_EVENT_TYPES.contains(&event_type)
}

pub fn is_user_facing_event_parts(default_page_id: Option<&str>, event_type: &str) -> bool {
    default_page_id.is_some() || USER_FACING_EVENT_TYPES.contains(&event_type)
}

pub fn is_user_facing_event(event: &CoreEvent) -> bool {
    is_user_facing_event_parts(event.default_page_id.as_deref(), &event.event_type)
}

/// Convert a core Event to database Event model
pub fn event_to_db_model(app_id: &str, event: &CoreEvent) -> event::ActiveModel {
    let board_version = event
        .board_version
        .map(|(major, minor, patch)| format!("{}.{}.{}", major, minor, patch));

    let event_version = format!(
        "{}.{}.{}",
        event.event_version.0, event.event_version.1, event.event_version.2
    );

    let variables = if event.variables.is_empty() {
        None
    } else {
        serde_json::to_value(&event.variables).ok()
    };

    let config = if event.config.is_empty() {
        None
    } else {
        // Store config as base64 in JSON
        Some(
            json!({ "base64": base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &event.config) }),
        )
    };

    let inputs = if event.inputs.is_empty() {
        None
    } else {
        serde_json::to_value(&event.inputs).ok()
    };

    let notes = event
        .notes
        .as_ref()
        .and_then(|n| serde_json::to_value(n).ok());
    let canary = event
        .canary
        .as_ref()
        .and_then(|c| serde_json::to_value(c).ok());
    let variants = if event.variants.is_empty() {
        None
    } else {
        serde_json::to_value(&event.variants).ok()
    };

    event::ActiveModel {
        id: Set(event.id.clone()),
        app_id: Set(app_id.to_string()),
        name: Set(event.name.clone()),
        description: Set(if event.description.is_empty() {
            None
        } else {
            Some(event.description.clone())
        }),
        event_type: Set(event.event_type.clone()),
        active: Set(event.active),
        priority: Set(event.priority as i32),
        board_id: Set(Some(event.board_id.clone())),
        board_version: Set(board_version),
        node_id: Set(Some(event.node_id.clone())),
        page_id: Set(event.default_page_id.clone()),
        route: Set(event.route.clone()),
        is_default: Set(event.is_default),
        event_version: Set(event_version),
        execution_mode: Set(event.execution_mode.as_str().to_string()),
        exposure: Set(event.exposure.as_str().to_string()),
        variables: Set(variables),
        config: Set(config),
        inputs: Set(inputs),
        notes: Set(notes),
        canary: Set(canary),
        variants: Set(variants),
        correlation_mappings: Set(event
            .correlation_mappings
            .as_ref()
            .filter(|mappings| !mappings.is_empty())
            .and_then(|mappings| serde_json::to_value(mappings).ok())),
        keep_full_logs: Set(Some(event.keep_full_logs)),
        execution_tier: Set(event.execution_tier.clone()),
        created_at: Set(chrono::DateTime::from_timestamp(
            event
                .created_at
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs() as i64,
            0,
        )
        .unwrap_or_default()
        .fixed_offset()),
        updated_at: Set(chrono::Utc::now().fixed_offset()),
        // Setup tracking fields are only written by the remote-setup endpoint
        // (see routes::app::events::setup_event). Preserve existing values on
        // event upserts by leaving them NotSet here.
        setup_status: sea_orm::ActiveValue::NotSet,
        last_setup_at: sea_orm::ActiveValue::NotSet,
        last_setup_version: sea_orm::ActiveValue::NotSet,
        last_setup_error: sea_orm::ActiveValue::NotSet,
    }
}

/// Convert a database Event model to core Event
pub fn db_model_to_event(model: event::Model) -> flow_like_types::Result<CoreEvent> {
    let board_version = model.board_version.and_then(|v| {
        let parts: Vec<&str> = v.split('.').collect();
        if parts.len() == 3 {
            Some((
                parts[0].parse().ok()?,
                parts[1].parse().ok()?,
                parts[2].parse().ok()?,
            ))
        } else {
            None
        }
    });

    let event_version = {
        let parts: Vec<&str> = model.event_version.split('.').collect();
        if parts.len() == 3 {
            (
                parts[0].parse().unwrap_or(0),
                parts[1].parse().unwrap_or(0),
                parts[2].parse().unwrap_or(0),
            )
        } else {
            (0, 0, 0)
        }
    };

    let variables = model
        .variables
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();

    let config = model
        .config
        .and_then(|c| {
            if let Some(b64) = c.get("base64").and_then(|v| v.as_str()) {
                base64::Engine::decode(&base64::engine::general_purpose::STANDARD, b64).ok()
            } else {
                None
            }
        })
        .unwrap_or_default();

    let inputs: Vec<EventInput> = model
        .inputs
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();

    let notes: Option<ReleaseNotes> = model.notes.and_then(|v| serde_json::from_value(v).ok());

    let canary: Option<CanaryEvent> = model.canary.and_then(|v| serde_json::from_value(v).ok());

    let variants: Vec<EventVariant> = model
        .variants
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();

    let created_at =
        std::time::UNIX_EPOCH + std::time::Duration::from_secs(model.created_at.timestamp() as u64);
    let updated_at =
        std::time::UNIX_EPOCH + std::time::Duration::from_secs(model.updated_at.timestamp() as u64);

    Ok(CoreEvent {
        id: model.id,
        name: model.name,
        description: model.description.unwrap_or_default(),
        board_id: model.board_id.unwrap_or_default(),
        board_version,
        node_id: model.node_id.unwrap_or_default(),
        variables,
        config,
        active: model.active,
        canary,
        variants,
        priority: model.priority as u32,
        event_type: model.event_type,
        notes,
        event_version,
        created_at,
        updated_at,
        default_page_id: model.page_id,
        inputs,
        route: model.route,
        is_default: model.is_default,
        execution_mode: EventExecutionMode::parse(&model.execution_mode),
        exposure: EventExposure::parse(&model.exposure),
        correlation_mappings: model
            .correlation_mappings
            .and_then(|value| serde_json::from_value(value).ok()),
        keep_full_logs: model.keep_full_logs.unwrap_or(false),
        execution_tier: model.execution_tier,
    })
}

/// The app that owns the event row with this id, whichever app that is.
pub async fn event_row_app_id<C>(db: &C, event_id: &str) -> flow_like_types::Result<Option<String>>
where
    C: ConnectionTrait,
{
    Ok(event::Entity::find_by_id(event_id)
        .select_only()
        .column(event::Column::AppId)
        .into_tuple::<String>()
        .one(db)
        .await?)
}

/// Sync an event to the database (upsert)
pub async fn sync_event_to_db<C>(
    db: &C,
    app_id: &str,
    event: &CoreEvent,
) -> flow_like_types::Result<()>
where
    C: ConnectionTrait,
{
    let model = event_to_db_model(app_id, event);

    let existing_app_id = event_row_app_id(db, &event.id).await?;

    if let Some(existing_app_id) = existing_app_id {
        if existing_app_id != app_id {
            tracing::error!(
                event_id = %event.id,
                requested_app_id = %app_id,
                existing_app_id = %existing_app_id,
                "Refusing to reassign an event database row across apps"
            );
            return Err(anyhow!("Event ID collision while synchronizing event"));
        }
        model.update(db).await?;
    } else {
        model.insert(db).await?;
    }

    Ok(())
}

/// Sync an event and its sink to the database
///
/// This is the main entry point for event creation/updates.
/// It syncs the event to the database and also creates/updates the associated sink,
/// including any external scheduler for cron events.
#[allow(dead_code)]
pub async fn sync_event_with_sink(
    db: &DatabaseConnection,
    state: &crate::state::AppState,
    app_id: &str,
    event: &CoreEvent,
) -> flow_like_types::Result<()> {
    sync_event_with_sink_tokens(db, state, app_id, event, None, None, None).await
}

pub async fn validate_event_schedule(
    state: &crate::state::AppState,
    event: &CoreEvent,
) -> flow_like_sinks::SchedulerResult<()> {
    if event.event_type != "cron" {
        return Ok(());
    }

    let Some(scheduler) = state.sink_scheduler.as_ref() else {
        return Ok(());
    };

    let cron_expression = extract_cron_expression(&event.config).unwrap_or_default();
    let config = flow_like_sinks::CronSinkConfig {
        expression: cron_expression.clone(),
        timezone: extract_cron_timezone(&event.config).unwrap_or_else(|| "UTC".to_string()),
        scheduled_for: extract_scheduled_for(&event.config),
        active: event.active,
        tenant_key: None,
    };

    scheduler.validate_schedule(&cron_expression, &config).await
}

/// Shortest gap between runs of a recurring schedule the hub arms for `event`. `None` for
/// events the plan limit does not cover: other event types, one-time schedules, events that
/// are off and events deployed to devices. The hub arms a cron whatever its `sink_execution`
/// or execution mode says, so those do not exempt it.
fn hosted_cron_interval_secs(event: &CoreEvent) -> Option<i64> {
    if event.event_type != "cron" || !arms_hub_trigger(event) {
        return None;
    }
    if extract_scheduled_for(&event.config).is_some() {
        return None;
    }
    let expression = extract_cron_expression(&event.config)?;
    let timezone = extract_cron_timezone(&event.config).unwrap_or_else(|| "UTC".to_string());
    flow_like_sinks::min_cron_interval_secs(&expression, &timezone)
}

/// The interval of the schedule the hub already holds for `event_id`: on, or paused without a
/// person switching it off. A save that does not make it faster keeps working on any plan.
async fn armed_cron_interval_secs(
    db: &DatabaseConnection,
    app_id: &str,
    event_id: &str,
) -> Result<Option<i64>, DbErr> {
    let sink = event_sink::Entity::find()
        .filter(event_sink::Column::EventId.eq(event_id))
        .filter(event_sink::Column::AppId.eq(app_id))
        .filter(event_sink::Column::SinkType.eq("cron"))
        .one(db)
        .await?;
    Ok(sink
        .filter(|sink| {
            sink.active || sink.paused_reason.is_some() || sink.run_as_released_at.is_some()
        })
        .and_then(|sink| {
            let expression = sink.cron_expression?;
            let timezone = sink.cron_timezone.as_deref().unwrap_or("UTC");
            flow_like_sinks::min_cron_interval_secs(&expression, timezone)
        }))
}

/// Refuses a hosted schedule that fires more often than the app's billing plan allows, unless
/// the hub already runs this event at least that often.
pub(crate) async fn ensure_cron_interval_allowed(
    state: &crate::state::AppState,
    app_id: &str,
    event: &CoreEvent,
) -> Result<(), crate::error::ApiError> {
    if !crate::quota::enforcing() {
        return Ok(());
    }
    let Some(interval) = hosted_cron_interval_secs(event) else {
        return Ok(());
    };
    if armed_cron_interval_secs(&state.db, app_id, &event.id)
        .await?
        .is_some_and(|armed| interval >= armed)
    {
        return Ok(());
    }
    let payer_id = crate::quota::resolve_payer(state, None, Some(app_id)).await?;
    let (plan, tier) = crate::quota::payer_plan(state, &payer_id).await?;
    if tier.min_cron_interval_secs > 0 && interval < tier.min_cron_interval_secs {
        return Err(crate::error::ApiError::cron_interval_exceeded(
            &plan,
            &payer_id,
            tier.min_cron_interval_secs,
            interval,
        ));
    }
    Ok(())
}

/// Whether saving `event` leaves its hub sink on.
pub(super) fn arms_hub_trigger(event: &CoreEvent) -> bool {
    event.active && !event.is_device_source()
}

/// Whoever saves an event becomes the user its hub sink runs as, so a save that leaves the
/// sink on is refused for a saver the sink would refuse to run as.
pub(crate) async fn ensure_saver_may_arm(
    state: &crate::state::AppState,
    app_id: &str,
    saver: &str,
    event: &CoreEvent,
) -> Result<(), crate::error::ApiError> {
    if arms_hub_trigger(event) {
        crate::routes::sink::service::ensure_actor_may_arm(state, app_id, saver).await?;
    }
    Ok(())
}

/// The (path, method) the sink row is keyed on. A device-only event holds no unique
/// (app, path, method) slot, so it can neither collide with nor block a hub event.
/// - HTTP/API events take the path from their config (default method POST)
/// - other events use the UI route
fn sink_route(event: &CoreEvent) -> (Option<String>, Option<String>) {
    if event.is_device_source() {
        return (None, None);
    }
    if matches!(event.event_type.as_str(), "api" | "http" | "webhook") {
        let path = extract_http_path(&event.config).or_else(|| event.route.clone());
        let method = extract_http_method(&event.config).unwrap_or_else(|| "POST".to_string());
        return (path, Some(method));
    }
    (event.route.clone(), None)
}

/// The event whose sink already holds the `(app, path, method)` slot that `event` would claim on
/// the hub. Device-only events hold no slot, so two of them may share a route; moving one back to
/// the hub claims it, and that conflict is reported before anything is written.
pub async fn hub_route_holder<C>(
    db: &C,
    app_id: &str,
    event: &CoreEvent,
) -> flow_like_types::Result<Option<String>>
where
    C: ConnectionTrait,
{
    let (Some(path), Some(method)) = sink_route(event) else {
        return Ok(None);
    };
    Ok(event_sink::Entity::find()
        .filter(event_sink::Column::AppId.eq(app_id))
        .filter(event_sink::Column::Path.eq(path))
        .filter(event_sink::Column::Method.eq(method))
        .filter(event_sink::Column::EventId.ne(event.id.as_str()))
        .one(db)
        .await?
        .map(|sink| sink.event_id))
}

/// Sync an event and its sink to the database, with the saving user and optional OAuth tokens
///
/// This is the main entry point for event creation/updates.
/// It syncs the event to the database and also creates/updates the associated sink,
/// including any external scheduler for cron events.
///
/// `saved_by` is the user saving the event; the sink runs as that user from now on.
/// `None` (system syncs) leaves the sink's run-as user untouched.
///
/// If `oauth_tokens` are provided, they will be encrypted and stored with the sink.
///
/// If `profile_json` is provided, it will be stored with the sink so triggered flows
/// can use the last updater's profile (bits, hubs) for model resolution.
///
/// OAuth grants and profile belong to the run-as user: when `saved_by` is someone else
/// than the sink ran as, the ones not provided here are dropped.
///
/// Discord and Telegram events copy the `webhook_secret` of their config to the sink,
/// where the bot door verifies it.
pub async fn sync_event_with_sink_tokens(
    db: &DatabaseConnection,
    state: &crate::state::AppState,
    app_id: &str,
    event: &CoreEvent,
    saved_by: Option<&str>,
    oauth_tokens: Option<&std::collections::HashMap<String, serde_json::Value>>,
    profile_json: Option<serde_json::Value>,
) -> flow_like_types::Result<()> {
    use crate::routes::sink::service::{SinkConfig, sink_type_from_event_type, sync_sink};

    validate_event_schedule(state, event)
        .await
        .map_err(|error| anyhow!("Invalid cron schedule for event {}: {}", event.id, error))?;

    // First sync the event
    sync_event_to_db(db, app_id, event).await?;

    // Derive sink configuration from event
    let sink_type = sink_type_from_event_type(&event.event_type);

    // Extract cron expression from event config if it's a cron event
    let cron_expression = if event.event_type == "cron" {
        extract_cron_expression(&event.config)
    } else {
        None
    };

    let cron_timezone = if event.event_type == "cron" {
        extract_cron_timezone(&event.config)
    } else {
        None
    };

    let cron_scheduled_for = if event.event_type == "cron" {
        extract_scheduled_for(&event.config)
    } else {
        None
    };

    let device_only = event.is_device_source();
    let (sink_path, sink_method) = sink_route(event);

    // Extract auth token from HTTP event config
    let config_auth_token = if matches!(event.event_type.as_str(), "api" | "http" | "webhook") {
        extract_http_auth_token(&event.config)
    } else {
        None
    };
    let webhook_secret = if matches!(event.event_type.as_str(), "discord" | "telegram") {
        extract_webhook_secret(&event.config)
    } else {
        None
    };

    // Encrypt OAuth tokens if provided
    let oauth_tokens_encrypted = oauth_tokens.and_then(|tokens| {
        serde_json::to_string(tokens)
            .ok()
            .map(|json| encrypt_token(&json, &state.encryption_key))
    });

    // Sync the sink (creates if not exists, updates if exists)
    sync_sink(
        db,
        state,
        SinkConfig {
            event_id: event.id.clone(),
            app_id: app_id.to_string(),
            sink_type: sink_type.to_string(),
            path: sink_path,
            method: sink_method,
            auth_token: config_auth_token,
            webhook_secret,
            cron_expression,
            cron_timezone,
            cron_scheduled_for,
            run_as_user_id: saved_by.map(ToOwned::to_owned),
            oauth_tokens_encrypted,
            profile_json,
            active: Some(arms_hub_trigger(event)),
            release_route: device_only,
        },
    )
    .await?;

    if event.event_type == "inbound_email" {
        crate::mail_ingress::address::sync_address(state, app_id, &event.id).await?;
    }

    Ok(())
}

/// Encrypt a token using AES-256-GCM
/// Returns base64-encoded ciphertext with prepended nonce
pub fn encrypt_token(token: &str, key: &[u8; 32]) -> String {
    crate::utils::crypto::encrypt_secret(token, key)
}

/// Decrypt a token using AES-256-GCM
/// Expects base64-encoded ciphertext with prepended nonce
pub fn decrypt_token(encrypted: &str, key: &[u8; 32]) -> Option<String> {
    crate::utils::crypto::decrypt_secret(encrypted, key)
}

/// Extract cron expression from event config bytes
pub(crate) fn extract_cron_expression(config: &[u8]) -> Option<String> {
    if config.is_empty() {
        return None;
    }

    // Try to parse as JSON
    let value: serde_json::Value = serde_json::from_slice(config).ok()?;

    // Look for common cron expression field names
    value
        .get("cron_expression")
        .or_else(|| value.get("cronExpression"))
        .or_else(|| value.get("cron"))
        .or_else(|| value.get("schedule"))
        .or_else(|| value.get("expression"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
}

/// Extract cron timezone from event config bytes
pub(crate) fn extract_cron_timezone(config: &[u8]) -> Option<String> {
    if config.is_empty() {
        return None;
    }

    let value: serde_json::Value = serde_json::from_slice(config).ok()?;

    value
        .get("timezone")
        .or_else(|| value.get("tz"))
        .or_else(|| value.get("cron_timezone"))
        .or_else(|| value.get("cronTimezone"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
}

/// Extract scheduled_for from event config bytes (for one-time cron events)
pub(crate) fn extract_scheduled_for(config: &[u8]) -> Option<flow_like_sinks::ScheduledLocal> {
    if config.is_empty() {
        return None;
    }

    let value: serde_json::Value = serde_json::from_slice(config).ok()?;
    let sf = value
        .get("scheduled_for")
        .or_else(|| value.get("scheduledFor"))?;

    let date = sf.get("date").and_then(|v| v.as_str())?.to_string();
    let time = sf.get("time").and_then(|v| v.as_str())?.to_string();

    Some(flow_like_sinks::ScheduledLocal { date, time })
}

/// Extract HTTP path from event config bytes (for api/http/webhook events)
pub(crate) fn extract_http_path(config: &[u8]) -> Option<String> {
    if config.is_empty() {
        return None;
    }

    let value: serde_json::Value = serde_json::from_slice(config).ok()?;

    value
        .get("path")
        .or_else(|| value.get("path_suffix"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
}

/// Extract HTTP method from event config bytes (for api/http/webhook events)
pub(crate) fn extract_http_method(config: &[u8]) -> Option<String> {
    if config.is_empty() {
        return None;
    }

    let value: serde_json::Value = serde_json::from_slice(config).ok()?;

    value
        .get("method")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_ascii_uppercase())
        .filter(|s| !s.is_empty())
}

fn normalize_http_auth_token(value: &str) -> &str {
    let trimmed = value.trim();
    if let Some((scheme, token)) = trimmed.split_once(' ')
        && scheme.eq_ignore_ascii_case("Bearer")
    {
        return token.trim();
    }
    trimmed
}

/// The Discord public key or Telegram secret token a bot event's config holds.
pub(crate) fn extract_webhook_secret(config: &[u8]) -> Option<String> {
    let value: serde_json::Value = serde_json::from_slice(config).ok()?;
    value
        .get("webhook_secret")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

/// Extract HTTP auth token from event config bytes (for api/http/webhook events)
fn extract_http_auth_token(config: &[u8]) -> Option<String> {
    if config.is_empty() {
        return None;
    }

    let value: serde_json::Value = serde_json::from_slice(config).ok()?;

    value
        .get("auth_token")
        .and_then(|v| v.as_str())
        .map(normalize_http_auth_token)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

/// Delete an event of `app_id` from the database. Every statement names the app, so an event id
/// that belongs to another app deletes nothing.
///
/// The inbound rows are drained in bounded batches first — registrations
/// before the auth rows they point at — so the event delete itself only
/// cascades to the handful of alias and setup rows.
pub async fn delete_event_from_db(
    db: &DatabaseConnection,
    dialect: DbDialect,
    app_id: &str,
    event_id: &str,
) -> flow_like_types::Result<()> {
    delete_in_batches::<event_remote_registration::Entity>(
        db,
        dialect,
        Condition::all()
            .add(event_remote_registration::Column::EventId.eq(event_id))
            .add(event_remote_registration::Column::AppId.eq(app_id)),
        DEFAULT_WRITE_CHUNK,
        None,
    )
    .await?;
    delete_in_batches::<event_remote_auth::Entity>(
        db,
        dialect,
        Condition::all()
            .add(event_remote_auth::Column::EventId.eq(event_id))
            .add(event_remote_auth::Column::AppId.eq(app_id)),
        DEFAULT_WRITE_CHUNK,
        None,
    )
    .await?;
    event::Entity::delete_many()
        .filter(event::Column::Id.eq(event_id))
        .filter(event::Column::AppId.eq(app_id))
        .exec(db)
        .await?;
    Ok(())
}

/// Delete an event of `app_id` and its sink from the database (and external scheduler)
pub async fn delete_event_with_sink(
    db: &DatabaseConnection,
    state: &crate::state::AppState,
    app_id: &str,
    event_id: &str,
) -> flow_like_types::Result<()> {
    use crate::routes::sink::service::delete_sink;

    // Delete sink first (handles external scheduler cleanup)
    delete_sink(db, state, app_id, event_id).await?;

    // Then delete the event
    delete_event_from_db(db, state.db_dialect, app_id, event_id).await?;

    Ok(())
}

/// Get an event from the database by ID, validating it belongs to the given app.
/// This prevents cross-app event access.
pub async fn get_event_from_db(
    db: &DatabaseConnection,
    event_id: &str,
    app_id: &str,
) -> flow_like_types::Result<CoreEvent> {
    let model = event::Entity::find_by_id(event_id)
        .filter(event::Column::AppId.eq(app_id))
        .one(db)
        .await?
        .ok_or_else(|| anyhow!("Event not found: {}", event_id))?;

    db_model_to_event(model)
}

/// [`get_event_from_db`] plus the row's `setupStatus` and `lastSetupAt`, which
/// the core event does not carry, so a caller needing both reads the row once.
pub async fn get_event_with_setup_status_from_db(
    db: &DatabaseConnection,
    event_id: &str,
    app_id: &str,
) -> flow_like_types::Result<(
    CoreEvent,
    Option<String>,
    Option<chrono::DateTime<chrono::FixedOffset>>,
)> {
    let model = event::Entity::find_by_id(event_id)
        .filter(event::Column::AppId.eq(app_id))
        .one(db)
        .await?
        .ok_or_else(|| anyhow!("Event not found: {}", event_id))?;
    let setup_status = model.setup_status.clone();
    let last_setup_at = model.last_setup_at;

    Ok((db_model_to_event(model)?, setup_status, last_setup_at))
}

/// Get an event from the database by ID, validating it belongs to the given app.
/// Returns None if not found.
pub async fn get_event_from_db_opt(
    db: &DatabaseConnection,
    event_id: &str,
    app_id: &str,
) -> flow_like_types::Result<Option<CoreEvent>> {
    let model = event::Entity::find_by_id(event_id)
        .filter(event::Column::AppId.eq(app_id))
        .one(db)
        .await?;

    match model {
        Some(m) => Ok(Some(db_model_to_event(m)?)),
        None => Ok(None),
    }
}

/// Get all events for an app from the database
pub async fn get_events_for_app(
    db: &DatabaseConnection,
    app_id: &str,
) -> flow_like_types::Result<Vec<CoreEvent>> {
    let models = event::Entity::find()
        .filter(event::Column::AppId.eq(app_id))
        .order_by_desc(event::Column::Priority)
        .order_by_asc(event::Column::Name)
        .all(db)
        .await?;

    models.into_iter().map(db_model_to_event).collect()
}

/// Get all active events for an app from the database
#[allow(dead_code)]
pub async fn get_active_events_for_app(
    db: &DatabaseConnection,
    app_id: &str,
) -> flow_like_types::Result<Vec<CoreEvent>> {
    let models = event::Entity::find()
        .filter(event::Column::AppId.eq(app_id))
        .filter(event::Column::Active.eq(true))
        .order_by_desc(event::Column::Priority)
        .order_by_asc(event::Column::Name)
        .all(db)
        .await?;

    models.into_iter().map(db_model_to_event).collect()
}

/// Get events by type for an app
#[allow(dead_code)]
pub async fn get_events_by_type(
    db: &DatabaseConnection,
    app_id: &str,
    event_type: &str,
) -> flow_like_types::Result<Vec<CoreEvent>> {
    let models = event::Entity::find()
        .filter(event::Column::AppId.eq(app_id))
        .filter(event::Column::EventType.eq(event_type))
        .filter(event::Column::Active.eq(true))
        .order_by_desc(event::Column::Priority)
        .all(db)
        .await?;

    models.into_iter().map(db_model_to_event).collect()
}

/// Get the event that links to a specific board
#[allow(dead_code)]
pub async fn get_event_by_board(
    db: &DatabaseConnection,
    app_id: &str,
    board_id: &str,
) -> flow_like_types::Result<Option<CoreEvent>> {
    let model = event::Entity::find()
        .filter(event::Column::AppId.eq(app_id))
        .filter(event::Column::BoardId.eq(board_id))
        .one(db)
        .await?;

    match model {
        Some(m) => Ok(Some(db_model_to_event(m)?)),
        None => Ok(None),
    }
}

/// Get the event that links to a specific page (A2UI events)
#[allow(dead_code)]
pub async fn get_event_by_page(
    db: &DatabaseConnection,
    app_id: &str,
    page_id: &str,
) -> flow_like_types::Result<Option<CoreEvent>> {
    let model = event::Entity::find()
        .filter(event::Column::AppId.eq(app_id))
        .filter(event::Column::PageId.eq(page_id))
        .one(db)
        .await?;

    match model {
        Some(m) => Ok(Some(db_model_to_event(m)?)),
        None => Ok(None),
    }
}

/// Get the event for a specific route path
#[allow(dead_code)]
pub async fn get_event_by_route(
    db: &DatabaseConnection,
    app_id: &str,
    route: &str,
) -> flow_like_types::Result<Option<CoreEvent>> {
    let model = event::Entity::find()
        .filter(event::Column::AppId.eq(app_id))
        .filter(event::Column::Route.eq(route))
        .one(db)
        .await?;

    match model {
        Some(m) => Ok(Some(db_model_to_event(m)?)),
        None => Ok(None),
    }
}

/// Get the default event for an app (the one shown at "/" or when no route matches)
#[allow(dead_code)]
pub async fn get_default_event(
    db: &DatabaseConnection,
    app_id: &str,
) -> flow_like_types::Result<Option<CoreEvent>> {
    let model = event::Entity::find()
        .filter(event::Column::AppId.eq(app_id))
        .filter(event::Column::IsDefault.eq(true))
        .one(db)
        .await?;

    match model {
        Some(m) => Ok(Some(db_model_to_event(m)?)),
        None => Ok(None),
    }
}

// ============================================================================
// Fallback functions - load from bucket if not in DB, then sync to DB
// ============================================================================

/// Get an event by ID with fallback to bucket if not in DB
/// If found in bucket, syncs to DB for future fast lookups
#[allow(dead_code)]
pub async fn get_event_with_fallback(
    db: &DatabaseConnection,
    app: &App,
    event_id: &str,
) -> flow_like_types::Result<CoreEvent> {
    // Try DB first
    if let Some(event) = get_event_from_db_opt(db, event_id, &app.id).await? {
        return Ok(event);
    }

    // Fallback to bucket
    let event = app.get_event(event_id, None).await?;

    // Sync to DB for future lookups
    if let Err(e) = sync_event_to_db(db, &app.id, &event).await {
        tracing::warn!("Failed to sync event {} to DB: {}", event_id, e);
    }

    Ok(event)
}

/// Get an event by ID with fallback, returning None if not found anywhere
pub async fn get_event_with_fallback_opt(
    db: &DatabaseConnection,
    app: &App,
    event_id: &str,
) -> flow_like_types::Result<Option<CoreEvent>> {
    // Try DB first
    if let Some(event) = get_event_from_db_opt(db, event_id, &app.id).await? {
        return Ok(Some(event));
    }

    // Fallback to bucket
    match app.get_event(event_id, None).await {
        Ok(event) => {
            // Sync to DB for future lookups
            if let Err(e) = sync_event_to_db(db, &app.id, &event).await {
                tracing::warn!("Failed to sync event {} to DB: {}", event_id, e);
            }
            Ok(Some(event))
        }
        Err(_) => Ok(None),
    }
}

/// Get all events for an app with fallback to bucket
/// If bucket has events not in DB, syncs them
pub async fn get_events_with_fallback(
    db: &DatabaseConnection,
    dialect: DbDialect,
    app: &App,
) -> flow_like_types::Result<Vec<CoreEvent>> {
    use futures::{StreamExt, TryStreamExt};

    // Try DB first
    let db_events = get_events_for_app(db, &app.id).await?;

    if !db_events.is_empty() {
        return Ok(db_events);
    }

    // Load and validate the complete artifact set before changing the mirror.
    // This prevents one unreadable artifact from leaving a partial DB snapshot
    // that subsequent reads would incorrectly treat as authoritative.
    let loads: Vec<_> = app
        .events
        .iter()
        .map(|event_id| load_manifest_event(app, event_id))
        .collect();
    let bucket_events: Vec<CoreEvent> = futures::stream::iter(loads)
        .buffered(MIRROR_BACKFILL_READ_CONCURRENCY)
        .try_collect()
        .await?;

    let models: Vec<event::ActiveModel> = {
        let mut seen = std::collections::HashSet::with_capacity(bucket_events.len());
        bucket_events
            .iter()
            .filter(|event| seen.insert(event.id.as_str()))
            .map(|event| event_to_db_model(&app.id, event))
            .collect()
    };
    if models.is_empty() {
        return Ok(bucket_events);
    }

    // Commit the mirror backfill atomically. The complete bucket result is
    // still safe to serve when a transient DB write fails; rollback keeps the
    // next request eligible to retry the repair. Every row is an upsert, so
    // the body may be re-run after a lost commit race.
    let models = Arc::new(models);
    let app_id = app.id.clone();
    let backfill =
        retry_transaction::<_, (), DbErr>(db, dialect, None, &RetryPolicy::idempotent(), |txn| {
            let models = models.clone();
            let app_id = app_id.clone();
            Box::pin(async move {
                for chunk in models.chunks(MIRROR_BACKFILL_WRITE_CHUNK) {
                    let written = event::Entity::insert_many(chunk.to_vec())
                        .on_conflict(mirror_backfill_conflict(&app_id))
                        .exec_without_returning(txn)
                        .await?;
                    if written < chunk.len() as u64 {
                        tracing::error!(
                            requested_app_id = %app_id,
                            "Refusing to reassign an event database row across apps"
                        );
                        return Err(DbErr::Custom(
                            "Event ID collision while synchronizing event".to_string(),
                        ));
                    }
                }
                Ok(())
            })
        })
        .await;
    if let Err(error) = backfill {
        tracing::warn!(
            app_id = %app.id,
            %error,
            "Failed to backfill event database mirror; transaction rolled back"
        );
    }

    Ok(bucket_events)
}

const MIRROR_BACKFILL_READ_CONCURRENCY: usize = 16;

/// Event rows carry JSON blobs, so a statement stays far below
/// [`DEFAULT_WRITE_CHUNK`] rows to keep one wire message small.
const MIRROR_BACKFILL_WRITE_CHUNK: usize = 100;

async fn load_manifest_event(app: &App, event_id: &str) -> flow_like_types::Result<CoreEvent> {
    let event = app.get_event(event_id, None).await?;
    if event.id != event_id {
        tracing::error!(
            expected_event_id = %event_id,
            artifact_event_id = %event.id,
            app_id = %app.id,
            "Event artifact ID does not match its manifest entry"
        );
        return Err(anyhow!("Event artifact ID mismatch"));
    }
    Ok(event)
}

/// Upsert on the primary key, guarded so a row owned by another app is left
/// untouched; the caller detects that as a short write. Mirrors the columns
/// [`event_to_db_model`] sets, so setup tracking survives like it does on
/// [`sync_event_to_db`].
fn mirror_backfill_conflict(app_id: &str) -> sea_orm::sea_query::OnConflict {
    use sea_orm::sea_query::{Expr, ExprTrait, OnConflict};

    OnConflict::column(event::Column::Id)
        .update_columns([
            event::Column::Name,
            event::Column::Description,
            event::Column::EventType,
            event::Column::Active,
            event::Column::Priority,
            event::Column::BoardId,
            event::Column::BoardVersion,
            event::Column::NodeId,
            event::Column::PageId,
            event::Column::Route,
            event::Column::IsDefault,
            event::Column::EventVersion,
            event::Column::ExecutionMode,
            event::Column::Exposure,
            event::Column::Variables,
            event::Column::Config,
            event::Column::Inputs,
            event::Column::Notes,
            event::Column::Canary,
            event::Column::Variants,
            event::Column::CorrelationMappings,
            event::Column::CreatedAt,
            event::Column::UpdatedAt,
        ])
        .action_and_where(Expr::col((event::Entity, event::Column::AppId)).eq(app_id))
        .to_owned()
}

/// Get event by route with fallback - searches bucket events if not in DB
#[allow(dead_code)]
pub async fn get_event_by_route_with_fallback(
    db: &DatabaseConnection,
    app: &App,
    route: &str,
) -> flow_like_types::Result<Option<CoreEvent>> {
    // Try DB first
    if let Some(event) = get_event_by_route(db, &app.id, route).await? {
        return Ok(Some(event));
    }

    // Fallback: load all events from bucket using IDs and find by route
    for event_id in &app.events {
        match app.get_event(event_id, None).await {
            Ok(event) => {
                // Sync to DB
                if let Err(e) = sync_event_to_db(db, &app.id, &event).await {
                    tracing::warn!("Failed to sync event {} to DB: {}", event.id, e);
                }

                if event.route.as_deref() == Some(route) {
                    return Ok(Some(event));
                }
            }
            Err(e) => {
                tracing::warn!("Failed to load event {} from bucket: {}", event_id, e);
            }
        }
    }

    Ok(None)
}

/// Get default event with fallback - searches bucket events if not in DB
#[allow(dead_code)]
pub async fn get_default_event_with_fallback(
    db: &DatabaseConnection,
    app: &App,
) -> flow_like_types::Result<Option<CoreEvent>> {
    // Try DB first
    if let Some(event) = get_default_event(db, &app.id).await? {
        return Ok(Some(event));
    }

    // Fallback: load all events from bucket using IDs and find default
    for event_id in &app.events {
        match app.get_event(event_id, None).await {
            Ok(event) => {
                // Sync to DB
                if let Err(e) = sync_event_to_db(db, &app.id, &event).await {
                    tracing::warn!("Failed to sync event {} to DB: {}", event.id, e);
                }

                if event.is_default {
                    return Ok(Some(event));
                }
            }
            Err(e) => {
                tracing::warn!("Failed to load event {} from bucket: {}", event_id, e);
            }
        }
    }

    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flow_like::flow::pin::ValueType;
    use flow_like::flow::variable::{Variable, VariableType};

    fn secret(name: &str, value: Option<&str>) -> Variable {
        let mut variable = Variable::new(name, VariableType::String, ValueType::Normal);
        variable.secret = true;
        variable.default_value = value.map(|v| v.as_bytes().to_vec());
        variable
    }

    fn event_with(variables: HashMap<String, Variable>) -> CoreEvent {
        CoreEvent {
            id: "evt-1".to_string(),
            name: "Nightly sync".to_string(),
            description: String::new(),
            board_id: "board-1".to_string(),
            board_version: None,
            node_id: "node-1".to_string(),
            variables,
            config: Vec::new(),
            active: true,
            canary: None,
            variants: Vec::new(),
            priority: 0,
            event_type: "cron".to_string(),
            notes: None,
            event_version: (1, 0, 0),
            created_at: std::time::SystemTime::UNIX_EPOCH,
            updated_at: std::time::SystemTime::UNIX_EPOCH,
            default_page_id: None,
            inputs: Vec::new(),
            route: None,
            is_default: false,
            execution_mode: EventExecutionMode::default(),
            exposure: EventExposure::default(),
            correlation_mappings: None,
            keep_full_logs: false,
            execution_tier: None,
        }
    }

    fn value_of(event: &CoreEvent, id: &str) -> Option<String> {
        event.variables[id]
            .default_value
            .as_ref()
            .map(|bytes| String::from_utf8(bytes.clone()).unwrap())
    }

    fn cron_event(config: serde_json::Value) -> CoreEvent {
        let mut event = event_with(HashMap::new());
        event.config = serde_json::to_vec(&config).unwrap();
        event
    }

    #[test]
    fn hosted_recurring_schedule_reports_its_interval() {
        let event = cron_event(json!({ "expression": "0 */5 * * * *" }));
        assert_eq!(hosted_cron_interval_secs(&event), Some(300));
        let remote = cron_event(json!({ "expression": "0 * * * * *", "sink_execution": "HYBRID" }));
        assert_eq!(hosted_cron_interval_secs(&remote), Some(60));
    }

    #[test]
    fn a_local_sink_execution_still_counts_because_the_hub_arms_it() {
        let local = cron_event(json!({ "expression": "0 * * * * *", "sink_execution": "LOCAL" }));
        assert_eq!(hosted_cron_interval_secs(&local), Some(60));
    }

    #[test]
    fn one_time_inactive_device_and_other_events_are_exempt() {
        let one_time = cron_event(json!({
            "expression": null,
            "scheduled_for": { "date": "2030-01-01", "time": "09:00" }
        }));
        assert_eq!(hosted_cron_interval_secs(&one_time), None);

        let mut inactive = cron_event(json!({ "expression": "0 * * * * *" }));
        inactive.active = false;
        assert_eq!(hosted_cron_interval_secs(&inactive), None);

        let mut device = cron_event(json!({ "expression": "0 * * * * *" }));
        device.set_device_source().unwrap();
        assert_eq!(hosted_cron_interval_secs(&device), None);

        let mut other = cron_event(json!({ "expression": "0 * * * * *" }));
        other.event_type = "http".to_string();
        assert_eq!(hosted_cron_interval_secs(&other), None);
    }

    #[test]
    fn device_source_survives_database_roundtrip_without_disabling_deployment() {
        use sea_orm::TryIntoModel;

        let mut event = event_with(HashMap::new());
        assert!(super::super::ensure_source_execution_allowed(&event).is_ok());
        event.set_device_source().unwrap();
        let mut row = event_to_db_model("app-1", &event);
        row.setup_status = Set(None);
        row.last_setup_at = Set(None);
        row.last_setup_version = Set(None);
        row.last_setup_error = Set(None);
        let restored = db_model_to_event(row.try_into_model().unwrap()).unwrap();

        assert!(restored.active);
        assert!(restored.is_device_source());
        assert!(super::super::ensure_source_execution_allowed(&restored).is_err());
    }

    #[test]
    fn device_only_http_event_holds_no_unique_sink_route() {
        let mut event = event_with(HashMap::new());
        event.event_type = "http".into();
        event.config = br#"{"path":"/hook","method":"put"}"#.to_vec();
        assert_eq!(
            sink_route(&event),
            (Some("/hook".to_string()), Some("PUT".to_string()))
        );

        event.set_device_source().unwrap();
        assert_eq!(sink_route(&event), (None, None));
    }

    #[test]
    fn clearing_the_device_marker_restores_the_sink_route() {
        let mut event = event_with(HashMap::new());
        event.event_type = "api".into();
        event.config = br#"{"path":"/hook"}"#.to_vec();
        event.set_device_source().unwrap();
        assert_eq!(sink_route(&event), (None, None));

        event.config = br#"{"path":"/hook"}"#.to_vec();
        assert_eq!(
            sink_route(&event),
            (Some("/hook".to_string()), Some("POST".to_string()))
        );
    }

    #[test]
    fn device_only_event_with_a_ui_route_keeps_no_sink_route() {
        let mut event = event_with(HashMap::new());
        event.event_type = "cron".into();
        event.route = Some("/daily".into());
        assert_eq!(sink_route(&event), (Some("/daily".to_string()), None));

        event.set_device_source().unwrap();
        assert_eq!(sink_route(&event), (None, None));
    }

    /// The round trip that used to erase secrets: read blanks the value, so the
    /// client sends it back empty and the save wrote that emptiness through.
    #[test]
    fn blank_secret_from_a_round_trip_keeps_the_stored_value() {
        let existing = event_with(HashMap::from([(
            "v1".to_string(),
            secret("TOKEN", Some("stored")),
        )]));
        let mut incoming = filter_event_secrets(existing.clone());
        assert_eq!(value_of(&incoming, "v1"), None);

        preserve_event_secrets(&mut incoming, &existing);

        assert_eq!(value_of(&incoming, "v1"), Some("stored".to_string()));
    }

    #[test]
    fn a_secret_the_client_sends_is_a_deliberate_change() {
        let existing = event_with(HashMap::from([(
            "v1".to_string(),
            secret("TOKEN", Some("stored")),
        )]));
        let mut incoming = event_with(HashMap::from([(
            "v1".to_string(),
            secret("TOKEN", Some("rotated")),
        )]));

        preserve_event_secrets(&mut incoming, &existing);

        assert_eq!(value_of(&incoming, "v1"), Some("rotated".to_string()));
    }

    #[test]
    fn non_secret_variables_are_left_alone() {
        let mut plain = Variable::new("LIMIT", VariableType::String, ValueType::Normal);
        plain.default_value = Some(b"10".to_vec());
        let existing = event_with(HashMap::from([("v1".to_string(), plain.clone())]));

        let mut cleared = plain.clone();
        cleared.default_value = None;
        let mut incoming = event_with(HashMap::from([("v1".to_string(), cleared)]));

        preserve_event_secrets(&mut incoming, &existing);

        assert_eq!(value_of(&incoming, "v1"), None);
    }

    #[test]
    fn a_newly_added_secret_has_nothing_to_restore() {
        let existing = event_with(HashMap::new());
        let mut incoming = event_with(HashMap::from([("v1".to_string(), secret("TOKEN", None))]));

        preserve_event_secrets(&mut incoming, &existing);

        assert_eq!(value_of(&incoming, "v1"), None);
    }

    #[test]
    fn canary_secrets_are_preserved_too() {
        let canary = |value: Option<&str>| CanaryEvent {
            weight: 0.5,
            variables: HashMap::from([("v1".to_string(), secret("TOKEN", value))]),
            board_id: "board-1".to_string(),
            board_version: None,
            node_id: "node-1".to_string(),
            created_at: std::time::SystemTime::UNIX_EPOCH,
            updated_at: std::time::SystemTime::UNIX_EPOCH,
        };

        let mut existing = event_with(HashMap::new());
        existing.canary = Some(canary(Some("stored")));
        let mut incoming = event_with(HashMap::new());
        incoming.canary = Some(canary(None));

        preserve_event_secrets(&mut incoming, &existing);

        let restored = incoming.canary.unwrap().variables["v1"]
            .default_value
            .clone();
        assert_eq!(restored, Some(b"stored".to_vec()));
    }

    #[test]
    fn variants_round_trip_through_the_db_model_and_an_empty_set_stores_null() {
        use flow_like::flow::event::{EventVariant, EventVariantMode};

        let mut event = event_with(HashMap::new());
        let model = event_to_db_model("app-1", &event);
        assert!(matches!(model.variants, Set(None)));

        event.variants = vec![EventVariant {
            name: "canary".to_string(),
            board_id: "board-2".to_string(),
            board_version: Some((1, 2, 3)),
            node_id: "node-2".to_string(),
            variables: HashMap::new(),
            default_page_id: None,
            mode: EventVariantMode::Live { weight: 0.25 },
            created_at: std::time::SystemTime::UNIX_EPOCH,
            updated_at: std::time::SystemTime::UNIX_EPOCH,
        }];
        let model = event_to_db_model("app-1", &event);
        let Set(Some(variants_json)) = model.variants else {
            panic!("a non-empty variant set must be stored as JSON");
        };

        let row = event::Model {
            id: "evt-1".to_string(),
            app_id: "app-1".to_string(),
            name: "Nightly sync".to_string(),
            description: None,
            event_type: "cron".to_string(),
            active: true,
            priority: 0,
            board_id: Some("board-1".to_string()),
            board_version: None,
            node_id: Some("node-1".to_string()),
            page_id: None,
            route: None,
            is_default: false,
            event_version: "1.0.0".to_string(),
            variables: None,
            config: None,
            inputs: None,
            notes: None,
            canary: None,
            variants: Some(variants_json),
            created_at: Default::default(),
            updated_at: Default::default(),
            execution_mode: "Local".to_string(),
            last_setup_at: None,
            last_setup_error: None,
            last_setup_version: None,
            setup_status: None,
            correlation_mappings: None,
            keep_full_logs: None,
            execution_tier: None,
            exposure: "PUBLIC".to_string(),
        };
        let restored = db_model_to_event(row).unwrap();

        assert_eq!(restored.variants.len(), 1);
        let variant = &restored.variants[0];
        assert_eq!(variant.name, "canary");
        assert_eq!(variant.board_id, "board-2");
        assert_eq!(variant.board_version, Some((1, 2, 3)));
        assert_eq!(variant.node_id, "node-2");
        assert_eq!(variant.mode, EventVariantMode::Live { weight: 0.25 });
    }

    #[test]
    fn execution_list_filter_clears_variants_alongside_the_canary() {
        use flow_like::flow::event::{EventVariant, EventVariantMode};

        let mut event = event_with(HashMap::new());
        event.variants = vec![EventVariant {
            name: "canary".to_string(),
            board_id: "board-2".to_string(),
            board_version: None,
            node_id: "node-2".to_string(),
            variables: HashMap::new(),
            default_page_id: None,
            mode: EventVariantMode::Live { weight: 0.25 },
            created_at: std::time::SystemTime::UNIX_EPOCH,
            updated_at: std::time::SystemTime::UNIX_EPOCH,
        }];

        let filtered = filter_event_list_execution(event);

        assert!(filtered.canary.is_none());
        assert!(filtered.variants.is_empty());
    }

    fn http_event(config: &str) -> CoreEvent {
        let mut event = event_with(HashMap::new());
        event.event_type = "http".to_string();
        event.config = config.as_bytes().to_vec();
        event
    }

    #[test]
    fn restored_http_config_keeps_the_live_auth_token() {
        let live = http_event(r#"{"path":"/hook","auth_token":"rotated"}"#);
        let mut restored = http_event(r#"{"path":"/hook","auth_token":"stale"}"#);

        preserve_event_config_secrets(&mut restored, &live);

        assert_eq!(
            extract_http_auth_token(&restored.config),
            Some("rotated".to_string())
        );
        let value: serde_json::Value = serde_json::from_slice(&restored.config).unwrap();
        assert_eq!(value["path"], "/hook");
    }

    #[test]
    fn a_token_cleared_live_stays_cleared_on_restore() {
        let live = http_event(r#"{"path":"/hook"}"#);
        let mut restored = http_event(r#"{"path":"/hook","auth_token":"revoked"}"#);

        preserve_event_config_secrets(&mut restored, &live);

        assert_eq!(extract_http_auth_token(&restored.config), None);
    }

    #[test]
    fn non_http_event_configs_are_left_alone() {
        let mut live = event_with(HashMap::new());
        live.config = br#"{"auth_token":"live"}"#.to_vec();
        let mut restored = event_with(HashMap::new());
        restored.config = br#"{"cron":"* * * * *"}"#.to_vec();
        let before = restored.config.clone();

        preserve_event_config_secrets(&mut restored, &live);

        assert_eq!(restored.config, before);
    }

    #[test]
    fn runtime_page_event_redaction_hides_only_the_direct_board_selector() {
        let ordinary = event_with(HashMap::new());
        assert_eq!(
            redact_page_event_board_metadata(ordinary.clone()).board_id,
            ordinary.board_id
        );

        let mut page = ordinary;
        page.default_page_id = Some("page-1".to_string());
        page.board_version = Some((1, 2, 3));
        let redacted = redact_page_event_board_metadata(page);

        assert_eq!(redacted.default_page_id.as_deref(), Some("page-1"));
        assert!(redacted.board_id.is_empty());
        assert!(redacted.board_version.is_none());
        assert!(redacted.node_id.is_empty());
    }

    fn bot_event(event_type: &str, config: &str) -> CoreEvent {
        let mut event = event_with(HashMap::new());
        event.event_type = event_type.to_string();
        event.config = config.as_bytes().to_vec();
        event
    }

    /// Telegram keeps sending the live secret token, and a rotated one must stay revoked.
    #[test]
    fn a_restored_bot_config_keeps_the_live_door_secret() {
        for event_type in ["discord", "telegram"] {
            let live = bot_event(event_type, r#"{"webhook_secret":"rotated"}"#);
            let mut restored = bot_event(
                event_type,
                r#"{"bot_name":"old","webhook_secret":"leaked"}"#,
            );
            preserve_event_config_secrets(&mut restored, &live);
            assert_eq!(
                extract_webhook_secret(&restored.config),
                Some("rotated".to_string())
            );
            let value: serde_json::Value = serde_json::from_slice(&restored.config).unwrap();
            assert_eq!(value["bot_name"], "old");

            let live = bot_event(event_type, "{}");
            let mut restored = bot_event(event_type, r#"{"webhook_secret":"leaked"}"#);
            preserve_event_config_secrets(&mut restored, &live);
            assert_eq!(extract_webhook_secret(&restored.config), None);
        }
    }

    /// A Discord public key is public, so it never becomes a Telegram secret token, and an
    /// archived secret of another type than the live event is dropped.
    #[test]
    fn a_bot_secret_never_crosses_event_types_on_restore() {
        let live = bot_event("discord", r#"{"webhook_secret":"discord-public-key"}"#);
        for config in ["{}", r#"{"webhook_secret":"old-telegram-secret"}"#] {
            let mut restored = bot_event("telegram", config);
            preserve_event_config_secrets(&mut restored, &live);
            assert_eq!(extract_webhook_secret(&restored.config), None);
        }
    }

    #[test]
    fn bot_events_carry_their_door_secret_from_the_config() {
        assert_eq!(
            extract_webhook_secret(br#"{"webhook_secret":" key "}"#),
            Some("key".to_string())
        );
        for config in [&b""[..], br#"{}"#, br#"{"webhook_secret":"  "}"#, b"[1]"] {
            assert_eq!(extract_webhook_secret(config), None);
        }
    }

    #[test]
    fn only_an_active_hub_event_arms_its_sink() {
        let mut event = bot_event("discord", "{}");
        event.active = true;
        assert!(arms_hub_trigger(&event));
        event.active = false;
        assert!(!arms_hub_trigger(&event));
        let mut device = bot_event("cron", r#"{"expression":"0 9 * * *"}"#);
        device.active = true;
        device.set_device_source().unwrap();
        assert!(!arms_hub_trigger(&device));
    }

    fn handler<'a>(source: &'a str, name: &'a str) -> &'a str {
        let body = source
            .split_once(&format!("\npub async fn {name}("))
            .unwrap_or_else(|| panic!("handler {name} exists"))
            .1;
        body.split_once("\n}\n").map_or(body, |(body, _)| body)
    }

    fn checks_before(name: &str, body: &str, check: &str, writes: &[&str]) {
        let checked = body
            .find(check)
            .unwrap_or_else(|| panic!("{name} calls {check}"));
        for write in writes {
            let written = body
                .find(write)
                .unwrap_or_else(|| panic!("{name} calls {write}"));
            assert!(checked < written, "{name} must call {check} before {write}");
        }
    }

    /// Every write that makes the actor the run-as user of a sink that is on checks the
    /// actor first, so no sink is armed for someone it would refuse to run as.
    #[test]
    fn each_arming_write_checks_the_actor_first() {
        let saves = [
            ".upsert_event(",
            "app.save()",
            "sync_event_with_sink_tokens(",
        ];
        for (source, handlers) in [
            (include_str!("upsert_event.rs"), &["upsert_event"][..]),
            (include_str!("restore_event.rs"), &["restore_event"][..]),
            (
                include_str!("canary.rs"),
                &[
                    "patch_canary",
                    "put_event_variants",
                    "promote_canary",
                    "abort_canary",
                ][..],
            ),
        ] {
            for name in handlers {
                checks_before(name, handler(source, name), "ensure_saver_may_arm(", &saves);
            }
        }
        let saver = include_str!("db.rs")
            .split_once("\npub(crate) async fn ensure_saver_may_arm(")
            .expect("the saver check")
            .1;
        assert!(saver[..saver.find("\n}\n").unwrap()].contains("ensure_actor_may_arm("));

        let management = include_str!("../../sink/management.rs");
        checks_before(
            "update_sink",
            handler(management, "update_sink"),
            "ensure_actor_may_arm(",
            &[".update(txn)"],
        );
        let service = include_str!("../../sink/service.rs");
        checks_before(
            "toggle_sink_active",
            handler(service, "toggle_sink_active"),
            "ensure_may_turn_on(",
            &["write_toggle("],
        );
        let private = |name: &str| {
            let body = service
                .split_once(&format!("\nasync fn {name}("))
                .unwrap_or_else(|| panic!("{name} exists"))
                .1;
            &body[..body.find("\n}\n").unwrap()]
        };
        assert!(private("ensure_may_turn_on").contains("ensure_actor_may_arm("));
        let toggle = private("write_toggle");
        checks_before(
            "write_toggle",
            toggle,
            ".transaction(",
            &["active: Set(turning_on)", "bind_run_as("],
        );
        checks_before(
            "write_toggle",
            toggle,
            "active: Set(turning_on)",
            &["bind_run_as("],
        );
    }

    async fn event_tables() -> DatabaseConnection {
        use sea_orm::{ConnectOptions, Database, Schema, sea_query::Table};

        let mut options = ConnectOptions::new("sqlite::memory:");
        options.max_connections(1);
        let db = Database::connect(options).await.unwrap();
        db.execute_unprepared("ATTACH DATABASE ':memory:' AS public")
            .await
            .unwrap();
        let schema = Schema::new(db.get_database_backend());
        for source in [
            schema.create_table_from_entity(event::Entity),
            schema.create_table_from_entity(event_remote_registration::Entity),
            schema.create_table_from_entity(event_remote_auth::Entity),
        ] {
            let mut table = Table::create();
            table.table(source.get_table_name().unwrap().clone());
            for column in source.get_columns() {
                table.col(column.clone());
            }
            db.execute(&table).await.unwrap();
        }
        db
    }

    async fn insert_published_event(db: &DatabaseConnection, app_id: &str, event_id: &str) {
        let mut event = event_with(HashMap::new());
        event.id = event_id.to_string();
        event_to_db_model(app_id, &event).insert(db).await.unwrap();
        let now = chrono::Utc::now().fixed_offset();
        event_remote_auth::ActiveModel {
            id: Set(format!("auth-{event_id}")),
            app_id: Set(app_id.to_string()),
            event_id: Set(event_id.to_string()),
            event_version: Set("1.0.0".to_string()),
            node_id: Set("node-1".to_string()),
            kind: Set("rest".to_string()),
            config_json: Set(json!({"type": "none"})),
            created_at: Set(now),
            updated_at: Set(now),
            variant: Set("stable".to_string()),
        }
        .insert(db)
        .await
        .unwrap();
        event_remote_registration::ActiveModel {
            id: Set(format!("registration-{event_id}")),
            app_id: Set(app_id.to_string()),
            event_id: Set(event_id.to_string()),
            event_version: Set("1.0.0".to_string()),
            kind: Set("rest_fn".to_string()),
            method: Set(Some("GET".to_string())),
            path: Set("/".to_string()),
            node_id: Set(None),
            schema_json: Set(None),
            extras_json: Set(None),
            auth_id: Set(Some(format!("auth-{event_id}"))),
            created_at: Set(now),
            variant: Set("stable".to_string()),
        }
        .insert(db)
        .await
        .unwrap();
    }

    async fn rows_of(db: &DatabaseConnection, event_id: &str) -> (u64, u64, u64) {
        use sea_orm::PaginatorTrait;

        (
            event::Entity::find()
                .filter(event::Column::Id.eq(event_id))
                .count(db)
                .await
                .unwrap(),
            event_remote_registration::Entity::find()
                .filter(event_remote_registration::Column::EventId.eq(event_id))
                .count(db)
                .await
                .unwrap(),
            event_remote_auth::Entity::find()
                .filter(event_remote_auth::Column::EventId.eq(event_id))
                .count(db)
                .await
                .unwrap(),
        )
    }

    #[tokio::test]
    async fn deleting_an_event_under_another_app_leaves_its_rows_alone() {
        let db = event_tables().await;
        insert_published_event(&db, "victim", "evt-victim").await;

        delete_event_from_db(&db, DbDialect::Postgres, "attacker", "evt-victim")
            .await
            .unwrap();
        assert_eq!(rows_of(&db, "evt-victim").await, (1, 1, 1));

        delete_event_from_db(&db, DbDialect::Postgres, "victim", "evt-victim")
            .await
            .unwrap();
        assert_eq!(rows_of(&db, "evt-victim").await, (0, 0, 0));
    }

    #[test]
    fn every_event_removal_step_names_the_app() {
        let handler = include_str!("delete_event.rs");
        assert!(handler.contains("cleanup_event(state, &app_id, event_id)"));
        assert!(handler.contains("delete_event_with_sink(&state.db, state, &app_id, event_id)"));
        let sink = include_str!("../../sink/service.rs")
            .split_once("\npub async fn delete_sink(")
            .expect("delete_sink exists")
            .1;
        let sink = &sink[..sink.find("\n}\n").unwrap()];
        assert!(sink.contains("event_sink::Column::AppId.eq(app_id)"));
        let teams = include_str!("../../../teams/management.rs")
            .split_once("\npub(crate) async fn cleanup_event(")
            .expect("cleanup_event exists")
            .1;
        assert!(
            teams[..teams.find("\n}\n").unwrap()]
                .contains("app_event_connection(state, app, event)")
        );
    }
}
