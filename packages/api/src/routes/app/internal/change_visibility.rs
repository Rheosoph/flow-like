use crate::{
    audit::TxnAudit,
    audit_branch_in,
    db::delete_in_batches,
    ensure_permission,
    entity::{app, membership, publication_log, sea_orm_active_enums::Visibility},
    error::ApiError,
    middleware::jwt::AppUser,
    permission::role_permission::RolePermissions,
    publication::{PublicationTarget, target::new_request},
    routes::app::team::remove_user::detach_membership_children,
    state::AppState,
};
use axum::{
    Extension, Json,
    extract::{Path, State},
};
use flow_like_types::create_id;
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, Condition, EntityTrait, IntoActiveModel,
    QueryFilter, QueryOrder, QuerySelect, Select,
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Memberships per purge transaction. Each membership drags its packages,
/// invitations and created API keys along, so this stays well under the
/// per-transaction row budget.
const MEMBERSHIP_PURGE_CHUNK: usize = 500;

/// One page of membership ids to detach and delete, smallest id first, each with
/// its member.
fn membership_page(condition: &Condition) -> Select<membership::Entity> {
    membership::Entity::find()
        .filter(condition.clone())
        .select_only()
        .column(membership::Column::Id)
        .column(membership::Column::UserId)
        .order_by_asc(membership::Column::Id)
        .limit(MEMBERSHIP_PURGE_CHUNK as u64)
}

/// Delete every membership of `app_id` matching `condition`, page by page, and
/// release the event sinks of each page's members as removing them from the
/// team does.
///
/// A membership cascades into its invitations and the technical users it
/// created, and deleting a technical user nulls its rows in four usage tables —
/// tens of thousands of rows for a single API key. Detaching those children in
/// their own bounded sweeps first leaves the membership rows as the only work
/// the delete transaction has to do.
async fn purge_memberships(
    state: &AppState,
    app_id: &str,
    condition: &Condition,
) -> Result<(), ApiError> {
    loop {
        let page: Vec<(String, String)> = membership_page(condition)
            .into_tuple()
            .all(&state.db)
            .await?;
        if page.is_empty() {
            return Ok(());
        }
        let (ids, members): (Vec<String>, Vec<String>) = page.into_iter().unzip();
        for membership_id in &ids {
            detach_membership_children(state, membership_id).await?;
        }
        let removed = delete_in_batches::<membership::Entity>(
            &state.db,
            state.db_dialect,
            condition.clone().add(membership::Column::Id.is_in(ids)),
            MEMBERSHIP_PURGE_CHUNK,
            Some(1),
        )
        .await?;
        if removed.rows == 0 {
            return Ok(());
        }
        if let Err(error) =
            crate::routes::sink::service::release_departed_members(state, app_id, &members).await
        {
            tracing::error!(%app_id, members = members.len(), %error, "Failed to pause the removed members' event sinks");
        }
    }
}

#[derive(Clone, Serialize, Deserialize, ToSchema)]
pub struct UpdateVisibilityBody {
    #[schema(value_type = String)]
    pub visibility: Visibility,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Transition {
    /// Private <-> Prototype: no restrictions.
    Toggle,
    /// Public <-> Public Request Join: no restrictions.
    PublicSwap,
    /// Prototype -> Public / Public Request Join: goes to review.
    Review,
}

fn transition(from: &Visibility, to: &Visibility) -> Option<Transition> {
    let restricted = |v: &Visibility| matches!(v, Visibility::Private | Visibility::Prototype);
    let public = |v: &Visibility| matches!(v, Visibility::Public | Visibility::PublicRequestAccess);
    if restricted(from) && restricted(to) {
        Some(Transition::Toggle)
    } else if public(from) && public(to) {
        Some(Transition::PublicSwap)
    } else if *from == Visibility::Prototype && public(to) {
        Some(Transition::Review)
    } else {
        None
    }
}

/// The following visibility changes are allowed:
/// - From Private to Prototype (no restrictions)
/// - From Public to Public Request Join (no restrictions)
/// - From Public Request Join to Public (no restrictions)
///
/// - From Prototype to Private (all users except the owner are removed)
/// - From Prototype to Public (goes to review)
/// - From Prototype to Public Request Join (goes to review)
/// - From Public to Prototype (requires review -> might be a paid app for example)
/// - From Public Request Join to Prototype (requires review -> might be a paid app for example)
#[utoipa::path(
    patch,
    path = "/apps/{app_id}/visibility",
    tag = "apps",
    params(
        ("app_id" = String, Path, description = "Application ID")
    ),
    request_body = UpdateVisibilityBody,
    responses(
        (status = 200, description = "Visibility updated"),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Forbidden"),
        (status = 404, description = "Application not found"),
        (status = 409, description = "BOT_WORKSPACE_LOCKED: the app is a bot's workspace, which stays private")
    )
)]
#[tracing::instrument(name = "PATCH /apps/{app_id}/visibility", skip(state, user, body))]
pub async fn change_visibility(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(app_id): Path<String>,
    Json(body): Json<UpdateVisibilityBody>,
) -> Result<Json<()>, ApiError> {
    ensure_permission!(user, &app_id, &state, RolePermissions::Owner);
    let sub = user.sub()?;

    let app = app::Entity::find_by_id(&app_id)
        .one(&state.db)
        .await?
        .ok_or(ApiError::NOT_FOUND)?;
    if app.bot_id.is_some() {
        return Err(crate::routes::bots::workspace::locked(&app_id));
    }

    if app.visibility == body.visibility {
        tracing::warn!(
            "App {} already has visibility set to {:?}",
            app_id,
            body.visibility
        );
        return Ok(Json(()));
    }

    let Some(transition) = transition(&app.visibility, &body.visibility) else {
        return Err(ApiError::FORBIDDEN);
    };
    crate::capacity::prepare_account(&state, &sub).await?;
    let (plan, tier) = crate::quota::payer_plan(&state, &sub).await?;
    let target = body.visibility.clone();
    let purge_members = transition == Transition::Toggle && target == Visibility::Private;
    let other_members = Condition::all()
        .add(membership::Column::AppId.eq(app_id.clone()))
        .add(membership::Column::UserId.ne(sub.clone()));

    let request_id = create_id();
    let log_id = create_id();
    let action = match transition {
        Transition::Toggle | Transition::PublicSwap => "app.visibility",
        Transition::Review => "app.visibility.request",
    };
    let audit = TxnAudit::resolve(&state, &user).await;

    state
        .transaction(|txn| {
            let app_id = app_id.clone();
            let sub = sub.clone();
            let target = target.clone();
            let request_id = request_id.clone();
            let log_id = log_id.clone();
            let plan = plan.clone();
            let audit = audit.clone();
            Box::pin(async move {
                let audited_visibility = target.clone();
                flow_like_db::coordination::app_capacity(txn, &app_id).await?;
                crate::db::coordination::coordinate(txn, "payments-app", &[&app_id]).await?;
                let app = app::Entity::find_by_id(&app_id)
                    .one(txn)
                    .await?
                    .ok_or(ApiError::NOT_FOUND)?;
                let still_owner = membership::Entity::find()
                    .filter(membership::Column::AppId.eq(&app_id))
                    .filter(membership::Column::UserId.eq(&sub))
                    .filter(membership::Column::RoleId.eq(app.owner_role_id.clone()))
                    .one(txn)
                    .await?
                    .is_some();
                if !still_owner {
                    return Err(ApiError::FORBIDDEN);
                }
                let now = chrono::Utc::now().fixed_offset();

                match transition {
                    Transition::Toggle | Transition::PublicSwap => {
                        crate::capacity::set_visibility(
                            txn,
                            &app_id,
                            &target,
                            &plan,
                            i64::from(tier.max_non_visible_projects),
                        )
                        .await?;
                        let mut app = app.into_active_model();
                        app.visibility = Set(target);
                        app.updated_at = Set(now);
                        app.update(txn).await?;
                    }
                    Transition::Review => {
                        let old_visibility = app.visibility.clone();
                        let mut updated_app = app.into_active_model();
                        updated_app.updated_at = Set(now);

                        new_request(
                            request_id.clone(),
                            &PublicationTarget::App(app_id.clone()),
                            target,
                            None,
                            now,
                        )
                        .insert(txn)
                        .await?;

                        publication_log::ActiveModel {
                            id: Set(log_id),
                            author_id: Set(Some(sub)),
                            request_id: Set(request_id),
                            message: Set(Some("Request initiated".to_string())),
                            visibility: Set(Some(old_visibility)),
                            created_at: Set(now),
                            updated_at: Set(now),
                        }
                        .insert(txn)
                        .await?;
                        updated_app.update(txn).await?;
                    }
                }
                audit_branch_in!(
                    txn,
                    audit,
                    app_id,
                    action,
                    "App",
                    app_id,
                    serde_json::json!({ "visibility": audited_visibility })
                )?;
                Ok::<_, ApiError>(())
            })
        })
        .await?;

    // Purge only after quota admission commits. A rejected visibility change
    // must not remove members from the existing public project.
    if purge_members {
        purge_memberships(&state, &app_id, &other_members).await?;
        crate::package_license::refresh_app(&state, &app_id).await;
    }

    Ok(Json(()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sea_orm::QueryTrait;
    use sea_orm::sea_query::PostgresQueryBuilder;

    #[test]
    fn membership_purge_reads_bounded_pages() {
        let sql = membership_page(&Condition::all().add(membership::Column::AppId.eq("app_1")))
            .into_query()
            .to_string(PostgresQueryBuilder);

        assert!(
            sql.contains(&format!("LIMIT {MEMBERSHIP_PURGE_CHUNK}")),
            "{sql}"
        );
        assert!(sql.contains(r#"ORDER BY "Membership"."id" ASC"#), "{sql}");
        assert!(sql.contains(r#""Membership"."appId" = 'app_1'"#), "{sql}");
        assert!(
            sql.starts_with(r#"SELECT "Membership"."id", "Membership"."userId" FROM"#),
            "each purged member's sinks are released: {sql}"
        );
    }

    /// Members are released once their memberships are gone, and only for pages this
    /// purge deleted: a page another removal emptied was released by that removal.
    #[test]
    fn a_purge_releases_each_page_after_deleting_it() {
        let source = include_str!("change_visibility.rs");
        let purge = source
            .split_once("\nasync fn purge_memberships(")
            .expect("the purge")
            .1;
        let purge = &purge[..purge.find("\n}\n").expect("the purge's end")];
        let order = [
            "delete_in_batches::<membership::Entity>(",
            "if removed.rows == 0 {",
            "release_departed_members(",
        ];
        let positions: Vec<usize> = order
            .iter()
            .map(|step| purge.find(step).unwrap_or_else(|| panic!("{step}")))
            .collect();
        assert!(positions.is_sorted(), "{order:?} at {positions:?}");
    }
}
