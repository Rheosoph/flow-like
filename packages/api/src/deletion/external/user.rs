//! Work an account's deletion hands to other deletion jobs or external systems.

use std::str::FromStr;

use flow_like_storage::object_store::path::Path;
use flow_like_types::anyhow;
use sea_orm::sea_query::{Expr, ExprTrait, Query};
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QuerySelect};

use super::delete_prefix;
use crate::deletion::drain::{Flow, Pass};
use crate::deletion::{DeletionRoot, job};
use crate::entity::{app, bot, membership, user};
use crate::error::ApiError;
use crate::state::AppState;
use crate::user_management::UserManagement;

/// Queues the deletion of every workspace of the account's bots, deleted bots included. A
/// workspace is an app with storage, members and runs, so it goes through its own plan; the
/// account's job only hands it over. Re-runnable: a queued job is returned as it is.
pub async fn queue_bot_workspaces(state: &AppState, owner_id: &str) -> Result<usize, ApiError> {
    let workspaces: Vec<String> = app::Entity::find()
        .select_only()
        .column(app::Column::Id)
        .filter(
            app::Column::BotId.in_subquery(
                Query::select()
                    .column(bot::Column::Id)
                    .from(bot::Entity)
                    .and_where(bot::Column::OwnerId.eq(owner_id))
                    .to_owned(),
            ),
        )
        .into_tuple()
        .all(&state.db)
        .await?;
    for app_id in &workspaces {
        job::enqueue(state, DeletionRoot::App, app_id, Some(owner_id)).await?;
    }
    Ok(workspaces.len())
}

/// Queues the deletion of every non-bot app where `owner_id` is the only member.
pub async fn queue_owned_apps(state: &AppState, owner_id: &str) -> Result<usize, ApiError> {
    let owned_apps: Vec<String> = app::Entity::find()
        .select_only()
        .column(app::Column::Id)
        .filter(app::Column::BotId.is_null())
        .filter(
            app::Column::Id.in_subquery(
                Query::select()
                    .column(membership::Column::AppId)
                    .from(membership::Entity)
                    .and_where(membership::Column::UserId.eq(owner_id))
                    .to_owned(),
            ),
        )
        .filter(Expr::not_exists(
            Query::select()
                .expr(Expr::val(1))
                .from(membership::Entity)
                .and_where(
                    Expr::col((membership::Entity, membership::Column::AppId))
                        .equals((app::Entity, app::Column::Id)),
                )
                .and_where(Expr::col((membership::Entity, membership::Column::UserId)).ne(owner_id))
                .to_owned(),
        ))
        .into_tuple()
        .all(&state.db)
        .await?;
    for app_id in &owned_apps {
        job::enqueue(state, DeletionRoot::App, app_id, Some(owner_id)).await?;
    }
    Ok(owned_apps.len())
}

/// `media/users/{sub}` on the content store, and `users/{sub}` on the content and meta stores,
/// paginated and re-runnable.
pub async fn delete_storage_prefixes(
    state: &AppState,
    sub: &str,
    pass: &mut Pass<'_>,
) -> Result<Flow, ApiError> {
    let credentials = state.master_credentials().await?;
    let meta = credentials.to_store(true).await?.as_generic();
    let content = credentials.to_store(false).await?.as_generic();
    let media_prefix = Path::from("media").join("users").join(sub);
    let user_prefix = Path::from("users").join(sub);
    for (store, prefix, label) in [
        (&content, &media_prefix, "user media"),
        (&content, &user_prefix, "user content"),
        (&meta, &user_prefix, "user meta"),
    ] {
        if delete_prefix(store, prefix, label, pass).await? == Flow::Suspend {
            return Ok(Flow::Suspend);
        }
    }
    Ok(Flow::Continue)
}

/// Cancels any active Stripe subscription immediately. Missing or already-canceled subscriptions
/// are treated as success so the step is re-runnable.
pub async fn cancel_stripe_subscription(state: &AppState, sub: &str) -> Result<(), ApiError> {
    let Some(stripe_client) = state.stripe_client.as_ref() else {
        return Ok(());
    };
    let Some(db_user) = user::Entity::find_by_id(sub).one(&state.db).await? else {
        return Ok(());
    };
    let Some(subscription_id) = db_user.subscription_id.as_deref() else {
        return Ok(());
    };
    let subscription_id = stripe::SubscriptionId::from_str(subscription_id).map_err(|error| {
        ApiError::internal_error(anyhow!(
            "invalid Stripe subscription id {subscription_id}: {error}"
        ))
    })?;
    match stripe::Subscription::cancel(
        stripe_client,
        &subscription_id,
        stripe::CancelSubscription::default(),
    )
    .await
    {
        Ok(_) => Ok(()),
        Err(stripe::StripeError::Stripe(request_error))
            if request_error.http_status == 404
                || request_error.code == Some(stripe::ErrorCode::ResourceMissing)
                || request_error.message.as_deref().is_some_and(|message| {
                    let lower = message.to_ascii_lowercase();
                    lower.contains("canceled") || lower.contains("no such subscription")
                }) =>
        {
            Ok(())
        }
        Err(error) => Err(error.into()),
    }
}

/// Removes the user's Cognito identity if configured and present.
pub async fn delete_identity(state: &AppState, sub: &str) -> Result<(), ApiError> {
    let username: Option<String> = user::Entity::find_by_id(sub)
        .select_only()
        .column(user::Column::Username)
        .into_tuple::<Option<String>>()
        .one(&state.db)
        .await?
        .flatten();
    let Some(username) = username.filter(|name| !name.trim().is_empty()) else {
        return Ok(());
    };
    let manager = UserManagement::new(state).await;
    manager.delete_user(&username).await?;
    Ok(())
}
