//! Execution routes module
//!
//! Contains routes for:
//! - Executor → API: progress reporting, event pushing
//! - User → API: long polling, status queries
//! - Public: JWKS for JWT verification

use crate::state::AppState;
use axum::{
    Router,
    extract::DefaultBodyLimit,
    routing::{get, post},
};

pub mod bits;
pub mod cancel;
pub mod models;
pub mod progress;
pub mod public_key;
pub mod quota;
pub mod tables;
pub mod widgets;

pub fn routes() -> Router<AppState> {
    Router::new()
        // Executor endpoints (require executor JWT)
        .route("/progress", post(progress::report_progress))
        .route("/quota", post(quota::report))
        .route("/quota/supervised", post(quota::supervised))
        .route(
            "/tables/commit",
            post(tables::commit_table).layer(DefaultBodyLimit::max(tables::MAX_REQUEST_BYTES)),
        )
        .route(
            "/tables/commit/owned",
            post(tables::commit_owned_table)
                .layer(DefaultBodyLimit::max(tables::MAX_REQUEST_BYTES)),
        )
        .route("/events", post(progress::push_events))
        .route(
            "/apps/{app_id}/teams/send",
            post(crate::teams::runtime::send),
        )
        .route(
            "/apps/{app_id}/teams/messages",
            post(crate::teams::lookup::messages),
        )
        .route(
            "/apps/{app_id}/teams/members",
            post(crate::teams::lookup::members),
        )
        .route(
            "/apps/{app_id}/mail/send",
            post(crate::routes::app::mail::executor_send_mail).layer(DefaultBodyLimit::max(
                crate::routes::app::mail::MAX_REQUEST_BYTES,
            )),
        )
        .route(
            "/apps/{app_id}/mail/reply",
            post(crate::routes::app::mail::executor_reply_mail).layer(DefaultBodyLimit::max(
                crate::routes::app::mail::MAX_REQUEST_BYTES,
            )),
        )
        .route(
            "/apps/{app_id}/realtime/publish",
            post(crate::routes::app::realtime::publish).layer(DefaultBodyLimit::max(64 * 1024)),
        )
        .route(
            "/apps/{app_id}/bots/ask",
            post(crate::routes::bots::ask::executor_ask_bot),
        )
        .route(
            "/apps/{app_id}/models/chat/completions",
            post(models::chat_completions).layer(DefaultBodyLimit::max(models::MAX_REQUEST_BYTES)),
        )
        .route(
            "/apps/{app_id}/models/systemone",
            post(models::systemone).layer(DefaultBodyLimit::max(models::MAX_REQUEST_BYTES)),
        )
        .nest(
            "/apps/{app_id}/locked",
            crate::routes::app::locked::executor_routes(),
        )
        .nest("/apps/{app_id}/cache", crate::routes::app::cache::routes())
        .route("/result", get(progress::executor_result))
        .route(
            "/apps/{app_id}/user",
            get(crate::routes::user::info::executor_user_info),
        )
        .route("/apps/{app_id}/hub", get(bits::get_hub))
        .route("/apps/{app_id}/bits", post(bits::search_bits))
        .route("/apps/{app_id}/bits/{bit_id}", get(bits::get_bit))
        .route("/apps/{app_id}/widgets", get(widgets::get_app_widgets))
        .route(
            "/apps/{app_id}/package-widgets",
            get(widgets::get_app_package_widgets),
        )
        // User endpoints (require user JWT)
        .route("/poll", get(progress::poll_status))
        // App-auth endpoints (require normal app access)
        .route(
            "/run/{run_id}",
            get(progress::get_run_status).delete(cancel::cancel_run),
        )
        // Public endpoints
        .route(
            "/.well-known/jwks.json",
            get(public_key::get_execution_jwks),
        )
}
