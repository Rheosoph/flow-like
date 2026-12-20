//! Self-service account deletion with a 30-day restorable grace period.

use std::collections::{HashMap, HashSet};
use std::str::FromStr;

use axum::{Extension, Json, extract::State, http::StatusCode};
use chrono::{DateTime, FixedOffset, SubsecRound};
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect, Set};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{
    audit::TxnAudit,
    audit_in,
    deletion::{DeletionRoot, job},
    entity::{app, deletion_job, membership, meta, sea_orm_active_enums::UserStatus, user},
    error::ApiError,
    mail::EmailMessage,
    middleware::jwt::AppUser,
    routes::sink::authority::RunAsDenial,
    state::AppState,
};

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct AccountDeletionStatus {
    pub scheduled: bool,
    pub scheduled_for: Option<DateTime<FixedOffset>>,
    pub requested_at: Option<DateTime<FixedOffset>>,
    pub restorable: bool,
}

#[derive(Clone, Debug, Deserialize, ToSchema)]
pub struct RequestAccountDeletionRequest {
    /// Must be `"DELETE"` to confirm scheduling account deletion.
    pub confirmation: String,
}

fn require_openid_sub(user: &AppUser) -> Result<&str, ApiError> {
    match user {
        AppUser::OpenID(openid) => Ok(openid.sub.as_str()),
        AppUser::Unauthorized => Err(ApiError::UNAUTHORIZED),
        _ => Err(ApiError::forbidden("Sign in to manage account deletion")),
    }
}

fn status_from_job(
    job_model: Option<&deletion_job::Model>,
    now: DateTime<FixedOffset>,
) -> AccountDeletionStatus {
    let Some(job_model) = job_model else {
        return AccountDeletionStatus {
            scheduled: false,
            scheduled_for: None,
            requested_at: None,
            restorable: false,
        };
    };
    if job_model.status == job::STATUS_DONE {
        return AccountDeletionStatus {
            scheduled: false,
            scheduled_for: None,
            requested_at: None,
            restorable: false,
        };
    }
    let restorable = job_model.status == job::STATUS_QUEUED
        && job_model.lease_until.is_some_and(|lease| lease > now);
    AccountDeletionStatus {
        scheduled: true,
        scheduled_for: job_model.lease_until,
        requested_at: Some(job_model.created_at),
        restorable,
    }
}

#[utoipa::path(
    get,
    path = "/user/deletion",
    tag = "user",
    description = "Check whether the signed-in user's account is scheduled for deletion.",
    responses(
        (status = 200, description = "Account deletion status", body = AccountDeletionStatus),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Sign in to manage account deletion")
    ),
    security(("bearer_auth" = []))
)]
#[tracing::instrument(name = "GET /user/deletion", skip(state, user))]
pub async fn get_status(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
) -> Result<Json<AccountDeletionStatus>, ApiError> {
    let sub = require_openid_sub(&user)?;
    let existing = job::find(&state, DeletionRoot::User, sub).await?;
    let now = chrono::Utc::now().fixed_offset();
    Ok(Json(status_from_job(existing.as_ref(), now)))
}

#[utoipa::path(
    post,
    path = "/user/deletion",
    tag = "user",
    description = "Schedule the signed-in user's account for deletion after a 30-day grace period.",
    request_body = RequestAccountDeletionRequest,
    responses(
        (status = 200, description = "Account deletion scheduled", body = AccountDeletionStatus),
        (status = 400, description = "Invalid confirmation text"),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Account cannot be self-deleted or session is not an interactive sign-in"),
        (status = 409, description = "Ownership transfer required or deletion has already started")
    ),
    security(("bearer_auth" = []))
)]
#[tracing::instrument(name = "POST /user/deletion", skip(state, user, body))]
pub async fn request(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Json(body): Json<RequestAccountDeletionRequest>,
) -> Result<Json<AccountDeletionStatus>, ApiError> {
    let sub = require_openid_sub(&user)?;
    if body.confirmation != "DELETE" {
        return Err(ApiError::bad_request(
            "Type DELETE to confirm account deletion",
        ));
    }

    let now = chrono::Utc::now().trunc_subsecs(3).fixed_offset();
    let db_user = user::Entity::find_by_id(sub)
        .one(&state.db)
        .await?
        .ok_or(ApiError::NOT_FOUND)?;
    let existing = job::find(&state, DeletionRoot::User, sub).await?;

    if db_user.status != UserStatus::Active {
        if let Some(existing_job) = existing.as_ref()
            && existing_job.status == job::STATUS_QUEUED
            && existing_job.lease_until.is_some_and(|lease| lease > now)
        {
            return Ok(Json(status_from_job(Some(existing_job), now)));
        }
        return Err(ApiError::forbidden(
            "Email privacy@flow-like.com to delete this account",
        ));
    }

    if let Some(existing_job) = existing.as_ref() {
        if existing_job.status == job::STATUS_QUEUED
            && existing_job.lease_until.is_some_and(|lease| lease > now)
        {
            return Ok(Json(status_from_job(Some(existing_job), now)));
        }
        if existing_job.status == job::STATUS_RUNNING || existing_job.status == job::STATUS_QUEUED {
            return Err(ApiError::conflict("Account deletion has already started"));
        }
    }

    let blocking_apps = find_sole_owner_shared_apps(&state, sub).await?;
    if !blocking_apps.is_empty() {
        return Err(ApiError::coded(
            StatusCode::CONFLICT,
            "OWNERSHIP_TRANSFER_REQUIRED",
            format!(
                "Transfer ownership or delete these apps first: {}",
                blocking_apps.join(", ")
            ),
        ));
    }

    let scheduled_for = (now + job::ACCOUNT_DELETION_GRACE).trunc_subsecs(3);
    let sub_owned = sub.to_owned();
    let audit = TxnAudit::resolve(&state, &user).await;
    let scheduled_job = state
        .transaction(move |txn| {
            let sub_owned = sub_owned.clone();
            let audit = audit.clone();
            Box::pin(async move {
                let scheduled = job::schedule_in(
                    txn,
                    DeletionRoot::User,
                    &sub_owned,
                    Some(&sub_owned),
                    scheduled_for,
                )
                .await?;
                audit_in!(
                    txn,
                    audit,
                    "user.account.deletion_requested",
                    "user",
                    sub_owned
                )?;
                Ok::<_, ApiError>(scheduled)
            })
        })
        .await?;

    // Best-effort post-commit side effects: never fail the deletion request.
    if let Err(error) = crate::routes::sink::service::release_member_sinks(
        &state,
        None,
        sub,
        RunAsDenial::AccountInactive,
    )
    .await
    {
        tracing::error!(user_id = %sub, %error, "Failed to pause event sinks on account deletion");
    }

    update_subscription_cancel_at_period_end(&state, &db_user, now, true).await;
    send_scheduled_email(&state, &db_user, scheduled_for).await;

    Ok(Json(status_from_job(Some(&scheduled_job), now)))
}

#[utoipa::path(
    delete,
    path = "/user/deletion",
    tag = "user",
    description = "Cancel a scheduled account deletion during the 30-day grace period and reactivate the account.",
    responses(
        (status = 200, description = "Account deletion canceled and account restored", body = AccountDeletionStatus),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Sign in to manage account deletion"),
        (status = 404, description = "No scheduled account deletion found"),
        (status = 409, description = "Deletion has already started")
    ),
    security(("bearer_auth" = []))
)]
#[tracing::instrument(name = "DELETE /user/deletion", skip(state, user))]
pub async fn restore(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
) -> Result<Json<AccountDeletionStatus>, ApiError> {
    let sub = require_openid_sub(&user)?;
    let existing = job::find(&state, DeletionRoot::User, sub)
        .await?
        .ok_or_else(|| ApiError::not_found("No scheduled account deletion found"))?;
    let now = chrono::Utc::now().trunc_subsecs(3).fixed_offset();
    if existing.status != job::STATUS_QUEUED
        || !existing.lease_until.is_some_and(|lease| lease > now)
    {
        return Err(ApiError::conflict("Deletion has already started"));
    }

    let sub_owned = sub.to_owned();
    let audit = TxnAudit::resolve(&state, &user).await;
    let restored = state
        .transaction(move |txn| {
            let sub_owned = sub_owned.clone();
            let audit = audit.clone();
            Box::pin(async move {
                let unscheduled = job::unschedule_in(txn, DeletionRoot::User, &sub_owned).await?;
                if !unscheduled {
                    return Ok::<bool, ApiError>(false);
                }
                user::Entity::update_many()
                    .set(user::ActiveModel {
                        status: Set(UserStatus::Active),
                        updated_at: Set(now),
                        ..Default::default()
                    })
                    .filter(user::Column::Id.eq(&sub_owned))
                    .exec(txn)
                    .await?;
                audit_in!(
                    txn,
                    audit,
                    "user.account.deletion_restored",
                    "user",
                    sub_owned
                )?;
                Ok(true)
            })
        })
        .await?;

    if !restored {
        return Err(ApiError::conflict("Deletion has already started"));
    }

    if let Ok(Some(db_user)) = user::Entity::find_by_id(sub).one(&state.db).await {
        update_subscription_cancel_at_period_end(&state, &db_user, now, false).await;
    }

    Ok(Json(AccountDeletionStatus {
        scheduled: false,
        scheduled_for: None,
        requested_at: None,
        restorable: false,
    }))
}

/// Returns display names (falling back to app IDs) of non-bot apps that have other members where
/// `sub` is the only holder of `App.ownerRoleId`.
async fn find_sole_owner_shared_apps(state: &AppState, sub: &str) -> Result<Vec<String>, ApiError> {
    let my_memberships: Vec<(String, String)> = membership::Entity::find()
        .select_only()
        .column(membership::Column::AppId)
        .column(membership::Column::RoleId)
        .filter(membership::Column::UserId.eq(sub))
        .into_tuple()
        .all(&state.db)
        .await?;
    if my_memberships.is_empty() {
        return Ok(Vec::new());
    }

    let my_roles: HashMap<String, String> = my_memberships.into_iter().collect();
    let app_ids: Vec<String> = my_roles.keys().cloned().collect();
    let candidate_apps: Vec<(String, Option<String>)> = app::Entity::find()
        .select_only()
        .column(app::Column::Id)
        .column(app::Column::OwnerRoleId)
        .filter(app::Column::Id.is_in(app_ids))
        .filter(app::Column::BotId.is_null())
        .filter(app::Column::OwnerRoleId.is_not_null())
        .into_tuple()
        .all(&state.db)
        .await?;

    let owner_apps: HashMap<String, String> = candidate_apps
        .into_iter()
        .filter_map(|(app_id, owner_role)| {
            let owner_role = owner_role?;
            if my_roles.get(&app_id) == Some(&owner_role) {
                Some((app_id, owner_role))
            } else {
                None
            }
        })
        .collect();
    if owner_apps.is_empty() {
        return Ok(Vec::new());
    }

    let owner_app_ids: Vec<String> = owner_apps.keys().cloned().collect();
    let other_members: Vec<(String, String)> = membership::Entity::find()
        .select_only()
        .column(membership::Column::AppId)
        .column(membership::Column::RoleId)
        .filter(membership::Column::AppId.is_in(owner_app_ids))
        .filter(membership::Column::UserId.ne(sub))
        .into_tuple()
        .all(&state.db)
        .await?;

    let mut has_other_member = HashSet::new();
    let mut has_other_owner = HashSet::new();
    for (app_id, role_id) in other_members {
        has_other_member.insert(app_id.clone());
        if owner_apps.get(&app_id) == Some(&role_id) {
            has_other_owner.insert(app_id);
        }
    }

    let mut blocking_ids: Vec<String> = has_other_member
        .into_iter()
        .filter(|app_id| !has_other_owner.contains(app_id))
        .collect();
    blocking_ids.sort();
    if blocking_ids.is_empty() {
        return Ok(Vec::new());
    }

    let meta_rows: Vec<(Option<String>, String, String)> = meta::Entity::find()
        .select_only()
        .column(meta::Column::AppId)
        .column(meta::Column::Lang)
        .column(meta::Column::Name)
        .filter(meta::Column::AppId.is_in(blocking_ids.clone()))
        .filter(meta::Column::BitId.is_null())
        .filter(meta::Column::TemplateId.is_null())
        .filter(meta::Column::CourseId.is_null())
        .filter(meta::Column::WidgetId.is_null())
        .filter(meta::Column::WasmPackageId.is_null())
        .filter(meta::Column::GroupId.is_null())
        .order_by_asc(meta::Column::Lang)
        .into_tuple()
        .all(&state.db)
        .await?;

    let mut names: HashMap<String, String> = HashMap::new();
    for (app_id, lang, name) in meta_rows {
        let Some(app_id) = app_id else {
            continue;
        };
        let trimmed = name.trim();
        if trimmed.is_empty() {
            continue;
        }
        if lang == "en" || !names.contains_key(&app_id) {
            names.insert(app_id, trimmed.to_owned());
        }
    }

    Ok(blocking_ids
        .into_iter()
        .map(|app_id| names.remove(&app_id).unwrap_or(app_id))
        .collect())
}

async fn update_subscription_cancel_at_period_end(
    state: &AppState,
    db_user: &user::Model,
    now: DateTime<FixedOffset>,
    cancel_at_period_end: bool,
) {
    let Some(stripe_client) = state.stripe_client.as_ref() else {
        return;
    };
    let Some(subscription_id) = db_user.subscription_id.as_deref() else {
        return;
    };
    if !db_user
        .subscription_period_end
        .is_some_and(|period_end| period_end > now)
    {
        return;
    }
    let Ok(sub_id) = stripe::SubscriptionId::from_str(subscription_id) else {
        tracing::warn!(user_id = %db_user.id, subscription_id, "Invalid Stripe subscription id");
        return;
    };
    let params = stripe::UpdateSubscription {
        cancel_at_period_end: Some(cancel_at_period_end),
        ..Default::default()
    };
    if let Err(error) = stripe::Subscription::update(stripe_client, &sub_id, params).await {
        tracing::error!(
            user_id = %db_user.id,
            subscription_id,
            cancel_at_period_end,
            %error,
            "Failed to update Stripe subscription cancellation state"
        );
    }
}

async fn send_scheduled_email(
    state: &AppState,
    db_user: &user::Model,
    scheduled_for: DateTime<FixedOffset>,
) {
    let Some(mail) = state.mail_client.as_ref() else {
        return;
    };
    let Some(email) = db_user
        .email
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        return;
    };
    let restore_url = crate::routes::invite::web_account_url(state);
    let (html, text) =
        crate::mail::templates::account_deletion_scheduled(scheduled_for, &restore_url);
    if let Err(error) = mail
        .send(EmailMessage {
            to: email.to_string(),
            subject: "Your Flow-Like account is scheduled for deletion".to_string(),
            body_html: Some(html),
            body_text: Some(text),
        })
        .await
    {
        tracing::error!(user_id = %db_user.id, %error, "Failed to send account deletion confirmation email");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_job(status: &str, lease_until: Option<DateTime<FixedOffset>>) -> deletion_job::Model {
        let now = chrono::Utc::now().fixed_offset();
        deletion_job::Model {
            id: "job-1".into(),
            root_kind: "User".into(),
            root_id: "user-1".into(),
            status: status.into(),
            phase: 0,
            cursor: None,
            attempts: 0,
            lease_until,
            last_error: None,
            requested_by: Some("user-1".into()),
            created_at: now,
            updated_at: now,
        }
    }

    #[test]
    fn non_openid_tokens_are_rejected_from_account_deletion() {
        assert!(
            matches!(require_openid_sub(&AppUser::Unauthorized), Err(e) if e.status() == StatusCode::UNAUTHORIZED)
        );
        let api_key = AppUser::APIKey(crate::middleware::jwt::ApiKey {
            key_id: "key-1".into(),
            api_key: "secret-1234".into(),
            app_id: "app-1".into(),
            creator_user_id: Some("user-1".into()),
        });
        let err = require_openid_sub(&api_key).unwrap_err();
        assert_eq!(err.status(), StatusCode::FORBIDDEN);
        assert_eq!(
            err.public_message(),
            Some("Sign in to manage account deletion")
        );
    }

    #[test]
    fn status_reports_restorable_only_while_queued_with_future_lease() {
        let now = chrono::Utc::now().fixed_offset();
        let future = now + chrono::Duration::days(10);
        let past = now - chrono::Duration::minutes(1);

        let none = status_from_job(None, now);
        assert!(!none.scheduled);
        assert!(!none.restorable);

        let grace = status_from_job(Some(&sample_job(job::STATUS_QUEUED, Some(future))), now);
        assert!(grace.scheduled);
        assert!(grace.restorable);
        assert_eq!(grace.scheduled_for, Some(future));

        let due = status_from_job(Some(&sample_job(job::STATUS_QUEUED, Some(past))), now);
        assert!(due.scheduled);
        assert!(!due.restorable);

        let running = status_from_job(Some(&sample_job(job::STATUS_RUNNING, Some(future))), now);
        assert!(running.scheduled);
        assert!(!running.restorable);

        let done = status_from_job(Some(&sample_job(job::STATUS_DONE, None)), now);
        assert!(!done.scheduled);
        assert!(!done.restorable);
    }
}
