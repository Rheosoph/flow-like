//! Executor → API: this hub's own description and Bits.
//!
//! A run resolves the models of its profile while it executes. The public
//! catalog routes answer an anonymous caller only on a hub with
//! `unauthorized_read`, and a run behind a per-run gateway reaches nothing but
//! its own callback routes, so the executor reads this hub's catalog here with
//! its JWT. Bits of other hubs are still read from those hubs.

use super::widgets::ensure_executor_may_read_app;
use crate::{error::ApiError, state::AppState};
use axum::{
    Json,
    extract::{Path, State},
    http::HeaderMap,
};
use flow_like::{bit::Bit, hub::BitSearchQuery};
use serde_json::Value;

const LANGUAGE: &str = "en";

/// This hub as `GET /api/v1` describes it, for a run of one of its apps.
#[utoipa::path(
    get,
    path = "/execution/apps/{app_id}/hub",
    tag = "execution",
    description = "This hub's public description, served to the executor running one of the app's boards.",
    params(("app_id" = String, Path, description = "Application ID")),
    responses(
        (status = 200, description = "This hub's public description", body = Object),
        (status = 400, description = "Invalid request or JWT"),
        (status = 403, description = "The run is not bound to this app")
    ),
    security(("executor_jwt" = []))
)]
#[tracing::instrument(name = "GET /execution/apps/{app_id}/hub", skip(state, headers))]
pub async fn get_hub(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(app_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    ensure_executor_may_read_app(&headers, &app_id)?;
    let hub = serde_json::to_value(&state.platform_config).map_err(|error| {
        ApiError::internal_error(flow_like_types::anyhow!(
            "Describing this hub for a run failed: {error}"
        ))
    })?;
    Ok(Json(crate::public_hub_value(hub)))
}

/// One Bit of this hub, for a run of one of its apps.
#[utoipa::path(
    get,
    path = "/execution/apps/{app_id}/bits/{bit_id}",
    tag = "execution",
    description = "One model or other Bit of this hub, served to the executor running one of the app's boards.",
    params(
        ("app_id" = String, Path, description = "Application ID"),
        ("bit_id" = String, Path, description = "Bit ID")
    ),
    responses(
        (status = 200, description = "The Bit", body = Bit),
        (status = 400, description = "Invalid request or JWT"),
        (status = 403, description = "The run is not bound to this app"),
        (status = 404, description = "This hub has no such Bit")
    ),
    security(("executor_jwt" = []))
)]
#[tracing::instrument(
    name = "GET /execution/apps/{app_id}/bits/{bit_id}",
    skip(state, headers)
)]
pub async fn get_bit(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((app_id, bit_id)): Path<(String, String)>,
) -> Result<Json<Bit>, ApiError> {
    ensure_executor_may_read_app(&headers, &app_id)?;
    crate::routes::bit::get_bit::load_bit(&state, &bit_id, LANGUAGE)
        .await?
        .map(Json)
        .ok_or(ApiError::NOT_FOUND)
}

/// This hub's Bits matching a search, for a run of one of its apps.
#[utoipa::path(
    post,
    path = "/execution/apps/{app_id}/bits",
    tag = "execution",
    description = "This hub's models and other Bits matching a search, served to the executor running one of the app's boards.",
    params(("app_id" = String, Path, description = "Application ID")),
    request_body = BitSearchQuery,
    responses(
        (status = 200, description = "The matching Bits", body = Vec<Bit>),
        (status = 400, description = "Invalid request or JWT"),
        (status = 403, description = "The run is not bound to this app")
    ),
    security(("executor_jwt" = []))
)]
#[tracing::instrument(
    name = "POST /execution/apps/{app_id}/bits",
    skip(state, headers, query)
)]
pub async fn search_bits(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(app_id): Path<String>,
    Json(query): Json<BitSearchQuery>,
) -> Result<Json<Vec<Bit>>, ApiError> {
    ensure_executor_may_read_app(&headers, &app_id)?;
    Ok(Json(
        crate::routes::bit::search_bits::load_bits(&state, &query, LANGUAGE).await?,
    ))
}
