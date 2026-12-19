use crate::{
    audit_branch, ensure_any_permission,
    error::ApiError,
    middleware::jwt::AppUser,
    permission::role_permission::RolePermissions,
    routes::app::db::{
        ScopeParams, resolve_write_connection, table_input_error, validate_table_name,
    },
    state::AppState,
};
use axum::{
    Extension, Json,
    extract::{Path, Query, State},
};
use flow_like_storage::contracts::database::DatabaseSelector;
use flow_like_storage::databases::vector::{VectorStore, lancedb::LanceDBVectorStore};

#[derive(Debug, Clone, serde::Deserialize)]
pub struct AddToDBPayload {
    pub items: Vec<flow_like_types::Value>,
}

#[utoipa::path(
    put,
    path = "/apps/{app_id}/db/{table}",
    tag = "database",
    description = "Insert rows into a table.",
    params(
        ("app_id" = String, Path, description = "Application ID"),
        ("table" = String, Path, description = "Table name")
    ),
    request_body = String,
    responses(
        (status = 200, description = "Items inserted", body = ()),
        (status = 400, description = "A row value does not fit its column or names a column the table does not have"),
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
    name = "PUT /apps/{app_id}/db/{table}",
    skip(state, user, scope, payload)
)]
pub async fn add_to_table(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path((app_id, table)): Path<(String, String)>,
    Query(scope): Query<ScopeParams>,
    Query(selector): Query<DatabaseSelector>,
    Query(selector_fields): Query<std::collections::HashMap<String, String>>,
    Json(payload): Json<AddToDBPayload>,
) -> Result<Json<()>, ApiError> {
    ensure_any_permission!(
        user,
        &app_id,
        &state,
        RolePermissions::WriteFiles,
        RolePermissions::WriteDatabase
    );
    validate_table_name(&table)?;
    super::validate_writable_selector(&selector)?;

    let connection = resolve_write_connection(&state, &user, &app_id, &scope).await?;
    let project_main = !scope.is_user_scoped() && selector.branch == "main";
    let has_selector = ["branch", "version", "tag", "read_only"]
        .iter()
        .any(|field| selector_fields.contains_key(*field));
    let mut db = if !has_selector {
        LanceDBVectorStore::from_connection(connection, table.clone()).await
    } else {
        LanceDBVectorStore::from_connection_with_selector(connection, table.clone(), selector)
            .await?
    };

    let row_count = payload.items.len();
    db.insert(payload.items).await.map_err(table_input_error)?;

    if project_main && crate::push_trigger::is_watched(&state, &app_id, &table).await {
        let version = db.reference().await.ok().map(|reference| reference.version);
        crate::push_trigger::rows_added(
            &state,
            crate::push_trigger::TableAppend {
                app_id: app_id.clone(),
                table: table.clone(),
                rows: row_count as u64,
                version,
                appender: crate::push_trigger::Appender::Person,
            },
        )
        .await;
    }

    audit_branch!(
        state,
        user,
        app_id,
        "database.rows.insert",
        "DatabaseTable",
        table,
        serde_json::json!({
            "row_count": row_count,
            "user_scoped": scope.is_user_scoped(),
        })
    );

    Ok(Json(()))
}
