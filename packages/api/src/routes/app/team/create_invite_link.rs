use crate::{
    audit::TxnAudit, audit_branch_in, ensure_permission, entity::invite_link, error::ApiError,
    middleware::jwt::AppUser, permission::role_permission::RolePermissions, state::AppState,
};
use axum::{
    Extension, Json,
    extract::{Path, State},
};
use flow_like_types::create_id;
use sea_orm::{ActiveModelTrait, EntityTrait};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct CreateInviteLinkPayload {
    pub name: Option<String>,
    pub max_uses: Option<i64>,
    /// Hours until the link expires. Omit or pass a non-positive value for a
    /// link that never expires.
    pub expires_in_hours: Option<i64>,
}

#[utoipa::path(
    put,
    path = "/apps/{app_id}/team/link",
    tag = "team",
    description = "Create an invite link for the app.",
    params(
        ("app_id" = String, Path, description = "Application ID")
    ),
    request_body = CreateInviteLinkPayload,
    responses(
        (status = 200, description = "Invite link created", body = ()),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Forbidden"),
        (status = 409, description = "BOT_WORKSPACE_LOCKED: the app is a bot's workspace, which is never shared")
    ),
    security(
        ("bearer_auth" = []),
        ("api_key" = []),
        ("pat" = [])
    )
)]
#[tracing::instrument(name = "PUT /apps/{app_id}/team/link", skip(state, user, payload))]
pub async fn create_invite_link(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(app_id): Path<String>,
    Json(payload): Json<CreateInviteLinkPayload>,
) -> Result<Json<()>, ApiError> {
    ensure_permission!(user, &app_id, &state, RolePermissions::Admin);

    let app = crate::entity::app::Entity::find_by_id(&app_id)
        .one(&state.db)
        .await?
        .ok_or(ApiError::NOT_FOUND)?;
    if app.bot_id.is_some() {
        return Err(crate::routes::bots::workspace::locked(&app_id));
    }
    if app.price > 0 {
        return Err(crate::payments::error(
            "PURCHASE_REQUIRED",
            "Use the owner's complimentary access action for a paid app",
        ));
    }

    let nonce = create_id();
    let link_id = create_id();

    // Normalize so 0 can never mean "unlimited" — only the explicit -1 does.
    let max_uses = match payload.max_uses {
        Some(uses) if uses > 0 => uses,
        _ => -1,
    };
    let expires_at = payload
        .expires_in_hours
        .filter(|hours| *hours > 0)
        .map(|hours| chrono::Utc::now().fixed_offset() + chrono::Duration::hours(hours));

    let new_link = invite_link::Model {
        id: link_id.clone(),
        app_id: app_id.clone(),
        name: payload.name,
        count_joined: 0,
        max_uses,
        expires_at,
        created_at: chrono::Utc::now().fixed_offset(),
        updated_at: chrono::Utc::now().fixed_offset(),
        token: nonce,
    };

    let new_link: invite_link::ActiveModel = new_link.into();
    let audit = TxnAudit::resolve(&state, &user).await;
    state
        .transaction(|txn| {
            let new_link = new_link.clone();
            let audit = audit.clone();
            let app_id = app_id.clone();
            let link_id = link_id.clone();
            Box::pin(async move {
                new_link.insert(txn).await?;
                audit_branch_in!(txn, audit, app_id, "invite.create", "InviteLink", link_id)?;
                Ok::<_, ApiError>(())
            })
        })
        .await?;
    Ok(Json(()))
}
