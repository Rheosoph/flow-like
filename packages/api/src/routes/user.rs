use crate::{entity::user, state::AppState};
use axum::{
    Router,
    routing::{delete, get, post},
};
use billing::get_billing_session;
use flow_like_types::create_id;
use info::user_info;
use pricing::get_pricing;
use sea_orm::{EntityTrait, QuerySelect, sea_query::OnConflict};
use subscribe::create_subscription_checkout;

/// Ensures a user row exists in the DB for the given `sub`.
/// Uses INSERT ... ON CONFLICT DO NOTHING so it's safe to call concurrently.
pub async fn ensure_user_exists(state: &AppState, sub: &str) -> Result<(), crate::error::ApiError> {
    let cache_key = format!("user_exists:{sub}");
    if state.get_cache::<bool>(&cache_key).unwrap_or(false) {
        return Ok(());
    }

    let existing = user::Entity::find_by_id(sub)
        .select_only()
        .column(user::Column::Id)
        .into_tuple::<String>()
        .one(&state.db)
        .await?;
    if existing.is_some() {
        state.set_cache(cache_key, true);
        return Ok(());
    }

    guard_deleted_account_resurrection(state, sub).await?;

    let now = chrono::Utc::now().fixed_offset();
    let user = user::ActiveModel {
        id: sea_orm::ActiveValue::Set(sub.to_string()),
        tracking_id: sea_orm::ActiveValue::Set(Some(create_id())),
        created_at: sea_orm::ActiveValue::Set(now),
        updated_at: sea_orm::ActiveValue::Set(now),
        last_seen_at: sea_orm::ActiveValue::Set(Some(now)),
        ..Default::default()
    };

    let res = user::Entity::insert(user)
        .on_conflict(OnConflict::column(user::Column::Id).do_nothing().to_owned())
        .exec(&state.db)
        .await;

    match res {
        Ok(_) | Err(sea_orm::DbErr::RecordNotInserted) => {
            state.set_cache(cache_key, true);
            Ok(())
        }
        Err(e) => Err(e.into()),
    }
}

/// Prevents a recently purged account from being resurrected by a lingering token or
/// background request within 24 hours of deletion completing. After 24 hours the finished
/// job row is cleared so generic OIDC hubs that reuse subject identifiers can sign up again.
pub(crate) async fn guard_deleted_account_resurrection(
    state: &AppState,
    sub: &str,
) -> Result<(), crate::error::ApiError> {
    let Some(job) =
        crate::deletion::job::find(state, crate::deletion::DeletionRoot::User, sub).await?
    else {
        return Ok(());
    };
    if job.status == crate::deletion::job::STATUS_DONE {
        let cutoff = chrono::Utc::now().fixed_offset() - chrono::Duration::hours(24);
        if job.updated_at > cutoff {
            return Err(crate::error::ApiError::coded(
                axum::http::StatusCode::GONE,
                "ACCOUNT_DELETED",
                "This account was deleted",
            ));
        }
        crate::deletion::job::clear_done(state, crate::deletion::DeletionRoot::User, sub).await?;
    }
    Ok(())
}

/// Uploads are signed for the file's real extension and the media-transformer
/// rewrites them to `.webp`, so the canonical stored object is always `{id}.webp`.
/// Mirrors `routes::profile::sign_profile_image`, tolerating rows that kept an
/// extension.
pub fn avatar_file_name(avatar_id: &str) -> String {
    match avatar_id.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => format!("{}.webp", stem),
        _ => format!("{}.webp", avatar_id),
    }
}

pub async fn sign_avatar(
    sub: &str,
    avatar_id: &str,
    state: &AppState,
) -> flow_like_types::Result<String> {
    let master_store = state.master_credentials().await?;
    let master_store = master_store.to_store(false).await?;
    let path = flow_like_storage::Path::from("media")
        .join("users")
        .join(sub)
        .join(avatar_file_name(avatar_id));
    let url = master_store
        .sign("GET", &path, std::time::Duration::from_secs(60 * 5))
        .await?;
    Ok(url.to_string())
}

pub mod availability;
pub mod billing;
pub mod bits;
pub mod bootstrap;
pub mod contacts;
pub mod data_query;
pub mod deletion;
pub mod get_invites;
pub mod groups;
pub mod handle;
pub mod identity;
pub mod info;
pub(crate) mod last_seen;
pub mod lookup;
pub mod manage_invite;
pub mod notifications;
pub mod pat;
pub mod pricing;
pub mod push_targets;
pub mod quotas;
pub mod schedules;
pub mod subscribe;
pub mod templates;
pub mod upsert_info;
mod usage_detail;
pub mod widgets;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/bootstrap", get(bootstrap::bootstrap))
        .route("/bits", get(bits::list_user_bits))
        .route(
            "/bits/{bit_id}",
            axum::routing::put(bits::upsert_user_bit).delete(bits::delete_user_bit),
        )
        .route(
            "/pat",
            get(pat::get_pats::get_pats).put(pat::create_pat::create_pat),
        )
        .route(
            "/pat/{pat_id}",
            axum::routing::delete(pat::delete_pat::delete_pat),
        )
        .route("/info", get(user_info).put(upsert_info::upsert_info))
        .route(
            "/deletion",
            get(deletion::get_status)
                .post(deletion::request)
                .delete(deletion::restore),
        )
        .route(
            "/availability",
            get(availability::get)
                .put(availability::set)
                .delete(availability::clear),
        )
        .route(
            "/availability/calendars",
            post(availability::calendars::link),
        )
        .route(
            "/availability/calendars/{id}",
            delete(availability::calendars::unlink),
        )
        .route(
            "/availability/calendars/refresh",
            post(availability::calendars::refresh),
        )
        .route("/billing", get(get_billing_session))
        .route("/pricing", get(get_pricing))
        .route("/usage/quotas", get(quotas::get_quotas))
        .route("/usage/operations", get(quotas::get_operations))
        .route(
            "/usage/operations/{id}",
            get(usage_detail::get_operation_detail),
        )
        .route("/subscribe", post(create_subscription_checkout))
        .route("/lookup", post(lookup::user_batch_lookup))
        .route("/contacts", get(contacts::user_contacts))
        .route("/lookup/{sub}", get(lookup::user_lookup))
        .route("/search/{query}", get(lookup::user_search))
        .route("/invites", get(get_invites::get_invites))
        .route("/templates", get(templates::get_templates))
        .route("/schedules", get(schedules::get_schedules))
        .route("/data/query", post(data_query::data_query))
        .route(
            "/data/query/describe",
            post(data_query::parameters::describe_data_query),
        )
        .route(
            "/data/query/options",
            post(data_query::parameters::data_query_options),
        )
        .route("/groups", get(groups::get_user_groups))
        .route("/widgets", get(widgets::get_widgets))
        .route("/notifications", get(notifications::get_notifications))
        .route(
            "/push-targets/register",
            post(push_targets::register_push_target),
        )
        .route(
            "/push-targets/{device_id}",
            get(push_targets::get_push_target_status)
                .patch(push_targets::update_push_target_status)
                .delete(push_targets::unregister_push_target),
        )
        .route(
            "/notifications/create",
            post(notifications::create_user_notification),
        )
        .route(
            "/notifications/list",
            get(notifications::list_notifications),
        )
        .route(
            "/notifications/read-all",
            post(notifications::mark_all_read),
        )
        .route(
            "/notifications/{notification_id}",
            delete(notifications::delete_notification),
        )
        .route(
            "/notifications/{notification_id}/read",
            post(notifications::mark_notification_read),
        )
        .route(
            "/invites/{invite_id}",
            post(manage_invite::accept_invite).delete(manage_invite::reject_invite),
        )
}
