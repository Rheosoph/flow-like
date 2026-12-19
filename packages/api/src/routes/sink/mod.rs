//! Sink routes module
//!
//! Provides endpoints for:
//! - Sink activation/deactivation (user can only toggle active state)
//! - HTTP sink triggers (/sink/trigger/http/{app_id}/{path})
//! - Telegram webhook triggers (/sink/trigger/telegram/{event_id})
//! - Discord interactions webhook triggers (/sink/trigger/discord/{event_id})
//! - Geofence crossings reported by devices (/sink/trigger/geofence/{event_id})
//! - Service-to-service triggers (/sink/trigger/async) - for cron, discord bot, telegram bot
//! - Listing all active sinks for user's apps
//!
//! Note: Sink config comes from the Event itself. We only store sink-specific
//! data like path and auth token. Sinks are auto-created when events are created.

use crate::state::AppState;
use axum::{
    Router,
    routing::{get, patch, post},
};

pub mod authority;
pub mod batch;
pub mod files_added;
pub mod geofence;
pub mod management;
pub mod retarget;
pub mod service;
mod telegram_updates;
pub mod trigger;

pub fn routes(mail_max_bytes: usize) -> Router<AppState> {
    Router::new()
        .route(
            "/trigger/teams/{connection_id}",
            post(crate::teams::runtime::incoming)
                .layer(axum::extract::DefaultBodyLimit::max(256 * 1024)),
        )
        .route(
            "/trigger/teams/{connection_id}/consent",
            get(crate::teams::management::consent),
        )
        .nest("/mail", crate::mail_ingress::routes(mail_max_bytes))
        // List all active sinks for apps user has access to
        .route("/", get(management::list_sinks))
        // List sinks for a specific app
        .route("/app/{app_id}", get(management::list_app_sinks))
        // Get/update/toggle a specific sink
        .route("/{event_id}", get(management::get_sink))
        .route("/{event_id}", patch(management::update_sink))
        .route("/{event_id}/toggle", post(management::toggle_sink))
        // Service-to-service trigger (for internal sink services: cron, discord bot, telegram bot)
        .route("/trigger/async", post(trigger::trigger_service))
        // Scheduled fires delivered in bulk by the queue consumer
        .route("/trigger/batch", post(batch::trigger_batch))
        // Files added to watched folders, reported by the storage event workers
        .route("/trigger/files", post(files_added::report_files_added))
        // List cron schedules (for docker-compose sink service to sync)
        .route("/schedules", get(trigger::get_cron_sinks))
        // List sink configs by type (for discord/telegram bots to sync)
        .route("/configs", get(trigger::get_sink_configs))
        // HTTP sink trigger - matches any method and path after app_id
        .route(
            "/trigger/http/{app_id}/{*path}",
            get(trigger::trigger_http)
                .post(trigger::trigger_http)
                .put(trigger::trigger_http)
                .patch(trigger::trigger_http)
                .delete(trigger::trigger_http)
                .head(trigger::trigger_http)
                .options(trigger::trigger_http),
        )
        // Telegram webhook trigger - async execution with secret token verification
        .route(
            "/trigger/telegram/{event_id}",
            post(trigger::trigger_telegram),
        )
        // Discord interactions webhook trigger - async execution with Ed25519 signature verification
        .route(
            "/trigger/discord/{event_id}",
            post(trigger::trigger_discord),
        )
        // Geofence crossings of Remote location events, reported by the device that monitors them
        .route(
            "/trigger/geofence/{event_id}",
            post(geofence::trigger_geofence),
        )
}
