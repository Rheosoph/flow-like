use crate::{
    audit::TxnAudit, audit_branch_in, ensure_permission, entity::widget, error::ApiError,
    middleware::jwt::AppUser, permission::role_permission::RolePermissions, state::AppState,
};
use axum::{
    Extension, Json,
    extract::{Path, State},
};
use flow_like::a2ui::widget::{Version, VersionType};
use sea_orm::sea_query::Expr;
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Clone, Deserialize, Serialize, ToSchema)]
pub struct CreateWidgetVersion {
    #[schema(value_type = String)]
    pub version_type: VersionType,
}

#[utoipa::path(
    post,
    path = "/apps/{app_id}/widgets/{widget_id}/versions",
    tag = "widgets",
    description = "Publish an immutable snapshot of a widget and advance its working copy.",
    params(
        ("app_id" = String, Path, description = "Application ID"),
        ("widget_id" = String, Path, description = "Widget ID")
    ),
    request_body = CreateWidgetVersion,
    responses(
        (status = 200, description = "New version as (major, minor, patch) tuple", body = (u32, u32, u32)),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Forbidden")
    ),
    security(
        ("bearer_auth" = []),
        ("api_key" = []),
        ("pat" = [])
    )
)]
#[tracing::instrument(
    name = "POST /apps/{app_id}/widgets/{widget_id}/versions",
    skip(state, user, payload)
)]
pub async fn create_widget_version(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path((app_id, widget_id)): Path<(String, String)>,
    Json(payload): Json<CreateWidgetVersion>,
) -> Result<Json<Version>, ApiError> {
    ensure_permission!(user, &app_id, &state, RolePermissions::WriteWidgets);

    if widget_id.is_empty() || app_id.is_empty() {
        return Err(ApiError::FORBIDDEN);
    }

    let guard = super::widget_mutation_guard(&state, &widget_id).await?;
    let mut app = state
        .scoped_app(
            &user.sub()?,
            &app_id,
            &state,
            crate::credentials::CredentialsAccess::EditApp,
        )
        .await?;

    guard.ensure_held()?;
    let version = app
        .create_widget_version(&widget_id, payload.version_type)
        .await?;

    // upsert_widget keeps this column in step with the stored widget; publishing
    // moves the working copy too, so the row would otherwise name a stale version.
    let audit = TxnAudit::resolve(&state, &user).await;
    state
        .transaction(|txn| {
            let app_id = app_id.clone();
            let widget_id = widget_id.clone();
            let audit = audit.clone();
            Box::pin(async move {
                widget::Entity::update_many()
                    .filter(widget::Column::Id.eq(&widget_id))
                    .filter(widget::Column::AppId.eq(&app_id))
                    .col_expr(
                        widget::Column::Version,
                        Expr::value(Some(format!("{}.{}.{}", version.0, version.1, version.2))),
                    )
                    .col_expr(
                        widget::Column::UpdatedAt,
                        Expr::value(chrono::Utc::now().fixed_offset()),
                    )
                    .exec(txn)
                    .await?;
                audit_branch_in!(
                    txn,
                    audit,
                    app_id,
                    "widget.version",
                    "Widget",
                    widget_id,
                    serde_json::json!({ "version": version })
                )?;
                Ok::<(), ApiError>(())
            })
        })
        .await?;

    guard.release().await;

    Ok(Json(version))
}
