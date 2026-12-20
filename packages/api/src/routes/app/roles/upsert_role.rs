use crate::{
    audit::TxnAudit,
    audit_branch_in, ensure_permission,
    entity::{membership, role},
    error::ApiError,
    middleware::jwt::AppUser,
    permission::role_permission::RolePermissions,
    routes::sink::service::{loses_execute_events, release_demoted_members},
    state::AppState,
};
use axum::{
    Extension, Json,
    extract::{Path, State},
};
use flow_like_types::create_id;
use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, QuerySelect};

enum RoleWrite {
    Updated {
        /// The edit took triggering events away from the role's members.
        demotes: bool,
    },
    Created,
}

#[utoipa::path(
    put,
    path = "/apps/{app_id}/roles/{role_id}",
    tag = "roles",
    description = "Create or update a role.",
    params(
        ("app_id" = String, Path, description = "Application ID"),
        ("role_id" = String, Path, description = "Role ID")
    ),
    request_body = String,
    responses(
        (status = 200, description = "Role saved", body = ()),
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
    name = "PUT /apps/{app_id}/roles/{role_id}",
    skip(state, user, payload)
)]
pub async fn upsert_role(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path((app_id, role_id)): Path<(String, String)>,
    Json(payload): Json<role::Model>,
) -> Result<Json<()>, ApiError> {
    ensure_permission!(user, &app_id, &state, RolePermissions::Admin);
    let permission = RolePermissions::from_bits(payload.permissions).ok_or(ApiError::FORBIDDEN)?;
    let is_owner = permission.contains(RolePermissions::Owner);
    let new_role_id = create_id();
    let audit = TxnAudit::resolve(&state, &user).await;

    let written = state
        .transaction(|txn| {
            let app_id = app_id.clone();
            let role_id = role_id.clone();
            let new_role_id = new_role_id.clone();
            let mut payload = payload.clone();
            let audit = audit.clone();
            Box::pin(async move {
                let role = role::Entity::find_by_id(role_id.clone())
                    .filter(role::Column::AppId.eq(app_id.clone()))
                    .one(txn)
                    .await?;

                if let Some(role) = role {
                    let permission =
                        RolePermissions::from_bits(role.permissions).ok_or(ApiError::FORBIDDEN)?;

                    payload.id = role.id;
                    payload.created_at = role.created_at;
                    payload.updated_at = chrono::Utc::now().fixed_offset();
                    payload.app_id = role.app_id;

                    if permission.contains(RolePermissions::Owner) {
                        payload.permissions = role.permissions;
                    }

                    if is_owner && !permission.contains(RolePermissions::Owner) {
                        tracing::warn!("Attempt to update a role with Owner permission");
                        return Err(ApiError::FORBIDDEN);
                    }

                    let demotes = RolePermissions::from_bits(payload.permissions)
                        .is_some_and(|after| loses_execute_events(permission, after));
                    let payload: role::ActiveModel = payload.into();
                    payload.reset_all().update(txn).await?;
                    audit_branch_in!(txn, audit, app_id, "role.update", "Role", role_id)?;
                    return Ok(RoleWrite::Updated { demotes });
                }

                if is_owner {
                    tracing::warn!("Attempt to create a role with Owner permission");
                    return Err(ApiError::FORBIDDEN);
                }

                payload.id = new_role_id.clone();
                payload.created_at = chrono::Utc::now().fixed_offset();
                payload.updated_at = chrono::Utc::now().fixed_offset();
                payload.app_id = Some(app_id.clone());

                let role: role::ActiveModel = payload.into();
                role.reset_all().insert(txn).await?;
                audit_branch_in!(txn, audit, app_id, "role.create", "Role", new_role_id)?;
                Ok::<_, ApiError>(RoleWrite::Created)
            })
        })
        .await?;

    if let Err(e) = state.invalidate_role_permissions(&role_id, &app_id).await {
        tracing::warn!(error = %e, %role_id, "Failed to invalidate permission cache after a role save");
    }
    crate::package_license::refresh_app(&state, &app_id).await;
    if let RoleWrite::Updated { demotes: true } = written {
        release_role_members(&state, &app_id, &role_id).await;
    }

    Ok(Json(()))
}

/// Releases the event sinks of the role's members once an edit took triggering events
/// away from the role. The edit has committed, so a failure is only logged.
async fn release_role_members(state: &AppState, app_id: &str, role_id: &str) {
    let members = membership::Entity::find()
        .filter(membership::Column::AppId.eq(app_id))
        .filter(membership::Column::RoleId.eq(role_id))
        .select_only()
        .column(membership::Column::UserId)
        .into_tuple::<String>()
        .all(&state.db)
        .await;
    match members {
        Ok(members) => release_demoted_members(state, app_id, &members).await,
        Err(error) => {
            tracing::error!(%app_id, %role_id, %error, "Failed to list the members of a role that no longer allows triggering events");
        }
    }
}
