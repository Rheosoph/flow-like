use crate::{
    audit::TxnAudit,
    audit_branch_in,
    deletion::{DeletionRoot, job},
    ensure_permission,
    entity::{meta, template},
    error::ApiError,
    middleware::jwt::{AppPermissionResponse, AppUser},
    permission::role_permission::RolePermissions,
    state::AppState,
    utils::fork::upload::upload_id_map,
};
use axum::{
    Extension, Json,
    extract::{Path, State},
};
use flow_like::flow::board::VersionType;
use flow_like_types::create_id;
use sea_orm::sea_query::ExprTrait;
use sea_orm::{ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Clone, Deserialize, Serialize, ToSchema)]
pub struct TemplateUpsert {
    pub changelog: Option<String>,
    #[schema(value_type = Option<String>)]
    pub version_type: Option<VersionType>,
    pub board_id: String,
    pub board_version: Option<(u32, u32, u32)>,
}

/// A saved template as (template id, (major, minor, patch)).
pub type TemplateRevision = (String, (u32, u32, u32));

async fn create_template(
    user: AppUser,
    state: AppState,
    permission: &AppPermissionResponse,
    app_id: &str,
    template_id: &str,
    template_data: &TemplateUpsert,
) -> Result<(String, (u32, u32, u32)), ApiError> {
    if !permission.has_permission(RolePermissions::ReadBoards) {
        return Err(ApiError::FORBIDDEN);
    }
    let template_id = if template_id == "new" {
        create_id()
    } else {
        template_id.to_string()
    };
    let sub = user.sub()?;
    let mut app = state
        .scoped_app(
            &sub,
            app_id,
            &state,
            crate::credentials::CredentialsAccess::EditApp,
        )
        .await?;
    let board_id = template_data.board_id.clone();
    let (template_id, version) = app
        .upsert_template(
            Some(template_id.clone()),
            template_data
                .version_type
                .clone()
                .unwrap_or(VersionType::Minor),
            board_id,
            template_data.board_version,
        )
        .await?;
    let now = chrono::Utc::now().fixed_offset();
    let meta_id = create_id();
    let version_label = format!("{}.{}.{}", version.0, version.1, version.2);

    state
        .transaction(|txn| {
            let template_id = template_id.clone();
            let app_id = app_id.to_string();
            let version_label = version_label.clone();
            let changelog = template_data.changelog.clone();
            let meta_id = meta_id.clone();
            Box::pin(async move {
                job::cancel(txn, DeletionRoot::Template, &template_id).await?;
                template::Entity::insert(template::ActiveModel {
                    id: Set(template_id.clone()),
                    app_id: Set(app_id),
                    version: Set(Some(version_label)),
                    changelog: Set(changelog),
                    created_at: Set(now),
                    updated_at: Set(now),
                    ..Default::default()
                })
                .exec_without_returning(txn)
                .await?;
                meta::Entity::insert(meta::ActiveModel {
                    id: Set(meta_id),
                    lang: Set("en".to_string()),
                    name: Set("New Template".to_string()),
                    template_id: Set(Some(template_id)),
                    created_at: Set(now),
                    updated_at: Set(now),
                    ..Default::default()
                })
                .exec_without_returning(txn)
                .await?;
                Ok::<_, ApiError>(())
            })
        })
        .await?;
    Ok((template_id, version))
}

#[tracing::instrument(
    name = "PUT /apps/{app_id}/templates/{template_id}",
    skip(state, user, template_data)
)]
#[utoipa::path(
    put,
    path = "/apps/{app_id}/templates/{template_id}",
    tag = "templates",
    description = "Create or update a template.",
    params(
        ("app_id" = String, Path, description = "Application ID"),
        ("template_id" = String, Path, description = "Template ID")
    ),
    request_body = TemplateUpsert,
    responses(
        (status = 200, description = "Template saved", body = String, content_type = "application/json"),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Forbidden")
    ),
    security(
        ("bearer_auth" = []),
        ("api_key" = []),
        ("pat" = [])
    )
)]
pub async fn upsert_template(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path((app_id, template_id)): Path<(String, String)>,
    Json(mut template_data): Json<TemplateUpsert>,
) -> Result<Json<TemplateRevision>, ApiError> {
    let permission = ensure_permission!(user, &app_id, &state, RolePermissions::WriteTemplates);

    if template_id.is_empty() || app_id.is_empty() {
        return Err(ApiError::FORBIDDEN);
    }

    let template_id = match upload_id_map(&state, &app_id).await? {
        Some(maps) => {
            template_data.board_id = maps.mint(&template_data.board_id);
            maps.mint(&template_id)
        }
        None => template_id,
    };

    let template = template::Entity::find()
        .filter(
            template::Column::AppId
                .eq(app_id.clone())
                .and(template::Column::Id.eq(template_id.clone())),
        )
        .one(&state.db)
        .await?;

    let mut template: template::ActiveModel = match template {
        Some(t) => t.into(),
        None => {
            let new_template = create_template(
                user,
                state,
                &permission,
                &app_id,
                &template_id,
                &template_data,
            )
            .await?;

            return Ok(Json(new_template));
        }
    };

    if let Some(changelog) = template_data.changelog {
        template.changelog = Set(Some(changelog));
    }

    let version_type = template_data.version_type.unwrap_or(VersionType::Patch);

    if !permission.has_permission(RolePermissions::ReadBoards) {
        return Err(ApiError::FORBIDDEN);
    }

    // Let´s create a new template version
    let sub = user.sub()?;
    let mut app = state
        .scoped_app(
            &sub,
            &app_id,
            &state,
            crate::credentials::CredentialsAccess::EditApp,
        )
        .await?;
    let app_upsert = app
        .upsert_template(
            Some(template_id),
            version_type,
            template_data.board_id,
            template_data.board_version,
        )
        .await?;
    template.version = Set(Some(format!(
        "{}.{}.{}",
        app_upsert.1.0, app_upsert.1.1, app_upsert.1.2
    )));

    template.updated_at = Set(chrono::Utc::now().fixed_offset());
    let cancelled_id = app_upsert.0.clone();
    let audit = TxnAudit::resolve(&state, &user).await;
    state
        .transaction(|txn| {
            let template = template.clone();
            let cancelled_id = cancelled_id.clone();
            let app_id = app_id.clone();
            let audit = audit.clone();
            Box::pin(async move {
                // The create branch cancels too, but a `202` leaves the
                // template row present until the drain reaches `DeleteRoot`,
                // so re-publishing its id lands here rather than there.
                job::cancel(txn, DeletionRoot::Template, &cancelled_id).await?;
                template.update(txn).await?;
                audit_branch_in!(
                    txn,
                    audit,
                    app_id,
                    "template.update",
                    "Template",
                    cancelled_id
                )?;
                Ok::<_, ApiError>(())
            })
        })
        .await?;

    Ok(Json(app_upsert))
}
