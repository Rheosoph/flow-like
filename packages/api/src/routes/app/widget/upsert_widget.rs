use crate::{
    audit_branch, ensure_permission,
    entity::{meta, widget},
    error::ApiError,
    middleware::jwt::AppUser,
    permission::role_permission::RolePermissions,
    state::AppState,
    utils::fork::upload::upload_id_map,
};
use axum::{
    Extension, Json,
    extract::{Path, State},
};
use flow_like::{
    a2ui::widget::Widget,
    app::remap::{ForkIdMap, remap_widget_json},
};
use flow_like_types::create_id;
use sea_orm::sea_query::Expr;
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter,
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Clone, Deserialize, Serialize, ToSchema)]
pub struct WidgetUpsert {
    #[schema(value_type = Object)]
    pub widget: Widget,
}

/// The widget an upload pushed, moved into the upload's id space together with the nodes,
/// pages, widgets and events it names.
fn rekey_uploaded_widget(
    widget: Widget,
    app_id: &str,
    maps: &ForkIdMap,
) -> Result<Widget, ApiError> {
    let new_widget_id = maps.mint(&widget.id);
    let mut document = serde_json::to_value(&widget)
        .map_err(|e| ApiError::internal(format!("serialize uploaded widget {}: {e}", widget.id)))?;
    let unrewritten = remap_widget_json(&mut document, maps);
    if !unrewritten.is_empty() {
        tracing::warn!(
            app_id = %app_id,
            widget_id = %new_widget_id,
            payloads = ?unrewritten,
            "uploaded widget has payloads that could not be re-keyed; they keep the local ids"
        );
    }
    let mut widget: Widget = serde_json::from_value(document).map_err(|e| {
        ApiError::bad_request(format!(
            "uploaded widget {new_widget_id} could not be read back after re-keying its ids: {e}"
        ))
    })?;
    widget.id = new_widget_id;
    Ok(widget)
}

/// Mirrors the widget's name onto its English meta row so a rename made through
/// the widget record alone still shows up in every listing that reads names from
/// metadata. `PUT /apps/{app_id}/meta` owns the remaining descriptive fields, so
/// `seed_description` is only written when the row has to be created — mirroring
/// it on every save would let a builder autosave wipe a description entered in
/// the app store sheet.
async fn upsert_widget_meta(
    db: &DatabaseConnection,
    widget_id: &str,
    name: &str,
    seed_description: Option<&str>,
) -> Result<(), ApiError> {
    let now = chrono::Utc::now().fixed_offset();
    let existing = meta::Entity::find()
        .filter(meta::Column::WidgetId.eq(widget_id))
        .filter(meta::Column::Lang.eq("en"))
        .one(db)
        .await?;

    if let Some(existing) = existing {
        if existing.name == name {
            return Ok(());
        }
        let mut model: meta::ActiveModel = existing.into();
        model.name = Set(name.to_string());
        model.updated_at = Set(now);
        model.update(db).await?;
        return Ok(());
    }

    meta::ActiveModel {
        id: Set(create_id()),
        lang: Set("en".to_string()),
        name: Set(name.to_string()),
        description: Set(seed_description.map(str::to_string)),
        widget_id: Set(Some(widget_id.to_string())),
        created_at: Set(now),
        updated_at: Set(now),
        ..Default::default()
    }
    .insert(db)
    .await?;

    Ok(())
}

#[utoipa::path(
    put,
    path = "/apps/{app_id}/widgets/{widget_id}",
    tag = "widgets",
    description = "Create or update a widget.",
    params(
        ("app_id" = String, Path, description = "Application ID"),
        ("widget_id" = String, Path, description = "Widget ID")
    ),
    request_body = WidgetUpsert,
    responses(
        (status = 200, description = "Widget saved", body = String, content_type = "application/json"),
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
    name = "PUT /apps/{app_id}/widgets/{widget_id}",
    skip(state, user, widget_data)
)]
pub async fn upsert_widget(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path((app_id, widget_id)): Path<(String, String)>,
    Json(widget_data): Json<WidgetUpsert>,
) -> Result<Json<Widget>, ApiError> {
    save_widget(state, user, app_id, widget_id, widget_data, None).await
}

pub(crate) async fn save_widget(
    state: AppState,
    user: AppUser,
    app_id: String,
    widget_id: String,
    widget_data: WidgetUpsert,
    reviewed: Option<&flow_like::app::upstream::Snapshot>,
) -> Result<Json<Widget>, ApiError> {
    ensure_permission!(user, &app_id, &state, RolePermissions::WriteWidgets);

    if widget_id.is_empty() || app_id.is_empty() {
        return Err(ApiError::FORBIDDEN);
    }

    let mut app = state
        .scoped_app(
            &user.sub()?,
            &app_id,
            &state,
            crate::credentials::CredentialsAccess::EditApp,
        )
        .await?;

    let mut widget = widget_data.widget;
    widget.id = widget_id;
    if let Some(maps) = upload_id_map(&state, &app_id).await? {
        widget = rekey_uploaded_widget(widget, &app_id, &maps)?;
    }
    let widget_id = widget.id.clone();

    let guard = super::widget_mutation_guard(&state, &widget_id).await?;
    if let Some(before) = reviewed {
        let expected = before.widgets.get(&widget_id);
        let row = widget::Entity::find_by_id(&widget_id)
            .one(&state.db)
            .await?;
        if row.as_ref().is_some_and(|row| row.app_id != app_id)
            || row.is_some() != expected.is_some()
        {
            return Err(ApiError::conflict("The widget changed after review."));
        }
        let store = state
            .master_credentials()
            .await?
            .to_store(true)
            .await?
            .as_generic();
        flow_like::app::upstream::verify_widget(store, &app_id, &widget_id, expected)
            .await
            .map_err(|_| ApiError::conflict("The widget changed after review."))?;
    }
    guard.ensure_held()?;
    app.save_widget(&widget).await?;

    let version = widget.version.map(|v| format!("{}.{}.{}", v.0, v.1, v.2));
    let now = chrono::Utc::now().fixed_offset();

    let created = widget::Entity::update_many()
        .filter(widget::Column::Id.eq(&widget_id))
        .filter(widget::Column::AppId.eq(&app_id))
        .col_expr(widget::Column::Version, Expr::value(version.clone()))
        .col_expr(widget::Column::UpdatedAt, Expr::value(now))
        .exec(&state.db)
        .await?
        .rows_affected
        == 0;

    if created {
        let new_widget = widget::ActiveModel {
            id: Set(widget_id.clone()),
            app_id: Set(app_id.to_string()),
            version: Set(version),
            created_at: Set(now),
            updated_at: Set(now),
        };

        widget::Entity::insert(new_widget)
            .exec_with_returning(&state.db)
            .await?;
    }

    upsert_widget_meta(
        &state.db,
        &widget_id,
        &widget.name,
        widget.description.as_deref(),
    )
    .await?;

    if created && !app.widget_ids.contains(&widget_id) {
        app.widget_ids.push(widget_id);
        app.save().await?;
    }

    guard.release().await;
    audit_branch!(
        state,
        user,
        app_id,
        if created {
            "widget.create"
        } else {
            "widget.update"
        },
        "Widget",
        widget.id
    );

    Ok(Json(widget))
}
