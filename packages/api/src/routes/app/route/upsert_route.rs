use crate::{
    audit::TxnAudit, audit_branch_in, ensure_permission, entity::event, error::ApiError,
    middleware::jwt::AppUser, permission::role_permission::RolePermissions, state::AppState,
};
use axum::{
    Extension, Json,
    extract::{Path, State},
};
use sea_orm::sea_query::Expr;
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter,
};
use serde::Deserialize;
use utoipa::ToSchema;

use super::get_routes::RouteMapping;

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreateRouteBody {
    pub path: String,
    pub event_id: String,
    #[serde(default)]
    pub is_default: bool,
}

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UpdateRouteBody {
    pub event_id: Option<String>,
    #[serde(default)]
    pub is_default: Option<bool>,
}

#[utoipa::path(
    post,
    path = "/apps/{app_id}/routes",
    tag = "routes",
    description = "Create a new route mapping (path → event).",
    params(
        ("app_id" = String, Path, description = "Application ID")
    ),
    request_body = CreateRouteBody,
    responses(
        (status = 200, description = "Route mapping created", body = RouteMapping),
        (status = 400, description = "Bad request"),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Forbidden"),
        (status = 404, description = "Event not found")
    ),
    security(
        ("bearer_auth" = []),
        ("api_key" = []),
        ("pat" = [])
    )
)]
#[tracing::instrument(name = "POST /apps/{app_id}/routes", skip(state, user, body))]
pub async fn create_route(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(app_id): Path<String>,
    Json(body): Json<CreateRouteBody>,
) -> Result<Json<RouteMapping>, ApiError> {
    ensure_permission!(user, &app_id, &state, RolePermissions::WriteEvents);

    let audit = TxnAudit::resolve(&state, &user).await;

    let updated = state
        .transaction(|txn| {
            let app_id = app_id.clone();
            let event_id = body.event_id.clone();
            let path = body.path.clone();
            let is_default = body.is_default;
            let audit = audit.clone();
            Box::pin(async move {
                let model = event::Entity::find_by_id(&event_id)
                    .filter(event::Column::AppId.eq(&app_id))
                    .one(txn)
                    .await?
                    .ok_or(ApiError::NOT_FOUND)?;

                if is_default {
                    clear_default_flag(txn, &app_id).await?;
                }

                let mut active: event::ActiveModel = model.into();
                active.route = Set(Some(path));
                active.is_default = Set(is_default);
                let updated = active.update(txn).await?;

                audit_branch_in!(
                    txn,
                    audit,
                    app_id,
                    "route.create",
                    "Route",
                    updated.id,
                    serde_json::json!({ "is_default": updated.is_default })
                )?;
                Ok::<_, ApiError>(updated)
            })
        })
        .await?;

    Ok(Json(RouteMapping {
        id: updated.id.clone(),
        path: body.path,
        event_id: updated.id,
        is_default: updated.is_default,
    }))
}

#[utoipa::path(
    put,
    path = "/apps/{app_id}/routes/{route_id}",
    tag = "routes",
    description = "Update an existing route mapping.",
    params(
        ("app_id" = String, Path, description = "Application ID"),
        ("route_id" = String, Path, description = "Route ID (event ID)")
    ),
    request_body = UpdateRouteBody,
    responses(
        (status = 200, description = "Route mapping updated", body = RouteMapping),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Forbidden"),
        (status = 404, description = "Route not found")
    ),
    security(
        ("bearer_auth" = []),
        ("api_key" = []),
        ("pat" = [])
    )
)]
#[tracing::instrument(name = "PUT /apps/{app_id}/routes/{route_id}", skip(state, user, body))]
pub async fn update_route(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path((app_id, route_id)): Path<(String, String)>,
    Json(body): Json<UpdateRouteBody>,
) -> Result<Json<RouteMapping>, ApiError> {
    ensure_permission!(user, &app_id, &state, RolePermissions::WriteEvents);

    let audit = TxnAudit::resolve(&state, &user).await;

    let (updated, path) = state
        .transaction(|txn| {
            let app_id = app_id.clone();
            let route_id = route_id.clone();
            let body_event_id = body.event_id.clone();
            let body_is_default = body.is_default;
            let audit = audit.clone();
            Box::pin(async move {
                let model = event::Entity::find_by_id(&route_id)
                    .filter(event::Column::AppId.eq(&app_id))
                    .one(txn)
                    .await?
                    .ok_or(ApiError::NOT_FOUND)?;

                let path = model.route.clone().ok_or(ApiError::NOT_FOUND)?;
                // Default-ness belongs to the path, so it travels with it when the path is
                // reassigned. Callers that only move a route omit `isDefault`, and forcing
                // false there silently drops the app's entry point.
                let inherited_default = model.is_default;

                if body_is_default == Some(true) {
                    clear_default_flag(txn, &app_id).await?;
                }

                let mut active: event::ActiveModel = model.into();
                if let Some(event_id) = &body_event_id {
                    // Reassign this route path to a different event
                    let target = event::Entity::find_by_id(event_id)
                        .filter(event::Column::AppId.eq(&app_id))
                        .one(txn)
                        .await?
                        .ok_or(ApiError::NOT_FOUND)?;

                    // Clear route from old event
                    active.route = Set(None);
                    active.is_default = Set(false);
                    active.update(txn).await?;

                    // Set route on new event
                    let mut target_active: event::ActiveModel = target.into();
                    target_active.route = Set(Some(path.clone()));
                    target_active.is_default = Set(body_is_default.unwrap_or(inherited_default));
                    let updated = target_active.update(txn).await?;

                    audit_branch_in!(
                        txn,
                        audit,
                        app_id,
                        "route.reassign",
                        "Route",
                        updated.id,
                        serde_json::json!({
                            "previous_event_id": route_id,
                            "is_default": updated.is_default,
                        })
                    )?;
                    return Ok((updated, path));
                }

                if let Some(is_default) = body_is_default {
                    active.is_default = Set(is_default);
                }
                let updated = active.update(txn).await?;

                audit_branch_in!(
                    txn,
                    audit,
                    app_id,
                    "route.update",
                    "Route",
                    updated.id,
                    serde_json::json!({ "is_default": updated.is_default })
                )?;
                Ok::<_, ApiError>((updated, path))
            })
        })
        .await?;

    Ok(Json(RouteMapping {
        id: updated.id.clone(),
        path,
        event_id: updated.id,
        is_default: updated.is_default,
    }))
}

async fn clear_default_flag<C: ConnectionTrait>(db: &C, app_id: &str) -> Result<(), ApiError> {
    event::Entity::update_many()
        .filter(event::Column::AppId.eq(app_id))
        .filter(event::Column::IsDefault.eq(true))
        .col_expr(event::Column::IsDefault, Expr::value(false))
        .exec(db)
        .await?;

    Ok(())
}
