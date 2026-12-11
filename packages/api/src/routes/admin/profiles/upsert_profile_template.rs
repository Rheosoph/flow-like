use crate::{
    entity::{
        app,
        sea_orm_active_enums::{Status, Visibility},
        template_profile,
    },
    error::ApiError,
    middleware::jwt::{AppUser, member_role, role_permissions},
    permission::{
        global_permission::GlobalPermission,
        role_permission::{RolePermissions, has_role_permission},
    },
    state::AppState,
};
use axum::{
    Extension, Json,
    extract::{Path, State},
};
use flow_like::profile::{Profile, ProfileApp};
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, to_value};
use std::collections::HashMap;

use super::validation::prepare_template;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct TemplateAppApproval {
    pub app_id: String,
    pub approved_by: String,
    pub approved_at: String,
}

pub(crate) fn deserialize_app_approvals(value: Option<&Value>) -> Vec<TemplateAppApproval> {
    let Some(raw) = value.filter(|raw| !raw.is_null()) else {
        return Vec::new();
    };
    serde_json::from_value::<Vec<TemplateAppApproval>>(raw.clone()).unwrap_or_else(|err| {
        tracing::warn!(error = %err, "Ignoring malformed template app approvals");
        Vec::new()
    })
}

pub(crate) async fn user_is_app_admin<C: ConnectionTrait>(
    db: &C,
    user_id: &str,
    app_id: &str,
) -> Result<bool, ApiError> {
    let Some(role) = member_role(db, user_id, app_id).await? else {
        return Ok(false);
    };
    let perms = role_permissions(&role)?;
    Ok(has_role_permission(&perms, RolePermissions::Admin))
}

async fn validate_template_apps_and_approvals<C: ConnectionTrait>(
    txn: &C,
    caller_sub: &str,
    apps: &[ProfileApp],
    existing_approvals: &[TemplateAppApproval],
    now: &str,
) -> Result<Vec<TemplateAppApproval>, ApiError> {
    if apps.is_empty() {
        return Ok(Vec::new());
    }

    let app_ids: Vec<String> = apps.iter().map(|app| app.app_id.clone()).collect();
    let app_rows = app::Entity::find()
        .filter(app::Column::Id.is_in(app_ids))
        .all(txn)
        .await?;
    let apps_by_id: HashMap<String, app::Model> = app_rows
        .into_iter()
        .map(|row| (row.id.clone(), row))
        .collect();
    let existing_by_id: HashMap<&str, &TemplateAppApproval> = existing_approvals
        .iter()
        .map(|entry| (entry.app_id.as_str(), entry))
        .collect();

    let mut approvals = Vec::new();
    for entry in apps {
        let Some(app_row) = apps_by_id.get(&entry.app_id) else {
            return Err(ApiError::bad_request(format!(
                "Linked app '{}' does not exist.",
                entry.app_id
            )));
        };
        if app_row.status == Status::Inactive {
            return Err(ApiError::bad_request(format!(
                "Linked app '{}' is inactive.",
                entry.app_id
            )));
        }
        if app_row.bot_id.is_some() {
            return Err(ApiError::bad_request(format!(
                "Bot workspace '{}' cannot be linked to a starter profile.",
                entry.app_id
            )));
        }
        if app_row.price > 0 {
            return Err(ApiError::bad_request(format!(
                "Paid app '{}' cannot be linked to a starter profile for auto-join.",
                entry.app_id
            )));
        }
        if app_row.default_role_id.is_none() {
            return Err(ApiError::bad_request(format!(
                "Linked app '{}' has no default role.",
                entry.app_id
            )));
        }

        match app_row.visibility {
            Visibility::Public => {}
            Visibility::Private | Visibility::PublicRequestAccess => {
                if user_is_app_admin(txn, caller_sub, &app_row.id).await? {
                    approvals.push(TemplateAppApproval {
                        app_id: app_row.id.clone(),
                        approved_by: caller_sub.to_string(),
                        approved_at: now.to_string(),
                    });
                } else if let Some(prev) = existing_by_id.get(app_row.id.as_str())
                    && user_is_app_admin(txn, &prev.approved_by, &app_row.id).await?
                {
                    approvals.push((*prev).clone());
                } else {
                    return Err(ApiError::forbidden(format!(
                        "Only an owner or admin of app '{}' can link it to a starter profile, because joining it needs their approval.",
                        app_row.id
                    )));
                }
            }
            Visibility::Offline | Visibility::Prototype => {
                return Err(ApiError::bad_request(format!(
                    "App '{}' cannot be linked to a starter profile.",
                    app_row.id
                )));
            }
        }
    }

    Ok(approvals)
}

#[tracing::instrument(
    name = "PUT /admin/profiles/{profile_id}",
    skip(state, user, profile_data)
)]
pub async fn upsert_profile_template(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(profile_id): Path<String>,
    Json(mut profile_data): Json<Profile>,
) -> Result<Json<Profile>, ApiError> {
    let caller_sub = user.sub()?;
    user.check_global_permission(&state, GlobalPermission::WriteProfile)
        .await?;
    prepare_template(&profile_id, &mut profile_data)?;

    state
        .transaction(|txn| {
            let profile_id = profile_id.clone();
            let profile_data = profile_data.clone();
            let caller_sub = caller_sub.clone();
            Box::pin(async move {
                crate::db::coordination::coordinate(txn, "profile-template", &[&profile_id])
                    .await?;

                let profile = template_profile::Entity::find()
                    .filter(template_profile::Column::Id.eq(profile_id))
                    .one(txn)
                    .await?;

                let now = chrono::Utc::now().fixed_offset();
                let now_rfc = now.to_rfc3339();
                let existing_approvals = profile
                    .as_ref()
                    .map(|p| deserialize_app_approvals(p.app_approvals.as_ref()))
                    .unwrap_or_default();

                let next_approvals = if let Some(apps) = profile_data.apps.as_deref() {
                    Some(
                        validate_template_apps_and_approvals(
                            txn,
                            &caller_sub,
                            apps,
                            &existing_approvals,
                            &now_rfc,
                        )
                        .await?,
                    )
                } else {
                    None
                };

                let apps: Option<Vec<Value>> = profile_data.apps.as_ref().map(|apps| {
                    apps.iter()
                        .map(|app| to_value(app).unwrap_or(Value::Null))
                        .collect()
                });
                let bots_json: Option<Value> = (!profile_data.template_bots.is_empty())
                    .then(|| to_value(&profile_data.template_bots))
                    .transpose()?;
                let approvals_json: Option<Value> = next_approvals
                    .filter(|list| !list.is_empty())
                    .map(to_value)
                    .transpose()?;
                let settings = to_value(profile_data.settings)?;

                if let Some(existing_profile) = profile {
                    let apps = match apps {
                        Some(apps) => Some(Value::Array(apps)),
                        None => existing_profile.apps.clone(),
                    };
                    let app_approvals = if profile_data.apps.is_some() {
                        approvals_json
                    } else {
                        existing_profile.app_approvals.clone()
                    };
                    let mut updated_profile: template_profile::ActiveModel =
                        existing_profile.into();
                    updated_profile.name = Set(profile_data.name.clone());
                    updated_profile.description = Set(profile_data.description.clone());
                    updated_profile.icon = Set(profile_data.icon.clone());
                    updated_profile.bit_ids = Set(Some(profile_data.bits.clone().into()));
                    updated_profile.bots = Set(bots_json);
                    updated_profile.app_approvals = Set(app_approvals);
                    updated_profile.hub = Set(profile_data.hub.clone());
                    updated_profile.hubs = Set(Some(profile_data.hubs.clone().into()));
                    updated_profile.interests = Set(Some(profile_data.interests.clone().into()));
                    updated_profile.tags = Set(Some(profile_data.tags.clone().into()));
                    updated_profile.theme = Set(profile_data.theme.clone());
                    updated_profile.apps = Set(apps.clone());
                    updated_profile.thumbnail = Set(profile_data.thumbnail.clone());
                    updated_profile.settings = Set(Some(settings.clone()));
                    updated_profile.secure = Set(profile_data.secure);
                    updated_profile.updated_at = Set(now);
                    let updated_profile = updated_profile.update(txn).await?;
                    return Ok(Json(Profile::from(updated_profile)));
                }

                let apps = apps.map(Value::Array);
                let new_profile = template_profile::ActiveModel {
                    id: Set(profile_data.id),
                    name: Set(profile_data.name),
                    description: Set(profile_data.description),
                    icon: Set(profile_data.icon),
                    secure: Set(profile_data.secure),
                    bit_ids: Set(Some(profile_data.bits.into())),
                    bots: Set(bots_json),
                    app_approvals: Set(approvals_json),
                    hub: Set(profile_data.hub),
                    hubs: Set(Some(profile_data.hubs.into())),
                    interests: Set(Some(profile_data.interests.into())),
                    settings: Set(Some(settings)),
                    tags: Set(Some(profile_data.tags.into())),
                    thumbnail: Set(profile_data.thumbnail),
                    apps: Set(apps),
                    theme: Set(profile_data.theme),
                    created_at: Set(now),
                    updated_at: Set(now),
                };

                let new_profile = new_profile.insert(txn).await?;

                Ok::<_, ApiError>(Json(Profile::from(new_profile)))
            })
        })
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::{membership, role, sea_orm_active_enums::ExecutionMode};
    use sea_orm::{ConnectOptions, Database, DatabaseConnection, Schema, sea_query::Table};

    async fn setup_db() -> DatabaseConnection {
        let mut options = ConnectOptions::new("sqlite::memory:");
        options.max_connections(1);
        let db = Database::connect(options).await.unwrap();
        db.execute_unprepared("ATTACH DATABASE ':memory:' AS public")
            .await
            .unwrap();
        let schema = Schema::new(db.get_database_backend());
        for source in [
            schema.create_table_from_entity(app::Entity),
            schema.create_table_from_entity(membership::Entity),
            schema.create_table_from_entity(role::Entity),
        ] {
            let mut table = Table::create();
            table.table(source.get_table_name().unwrap().clone());
            for column in source.get_columns() {
                table.col(column.clone());
            }
            db.execute(&table).await.unwrap();
        }
        db
    }

    async fn insert_app(
        db: &DatabaseConnection,
        id: &str,
        visibility: Visibility,
        status: Status,
        price: i64,
        bot_id: Option<&str>,
    ) {
        let now = chrono::DateTime::from_timestamp(1_800_000_000, 0)
            .unwrap()
            .fixed_offset();
        app::ActiveModel {
            id: Set(id.into()),
            status: Set(status),
            visibility: Set(visibility),
            execution_mode: Set(ExecutionMode::Any),
            default_role_id: Set(Some(format!("role-member-{id}"))),
            rating_sum: Set(0),
            rating_count: Set(0),
            download_count: Set(0),
            interactions_count: Set(0),
            total_size: Set(0),
            price: Set(price),
            bot_id: Set(bot_id.map(str::to_string)),
            allow_forking: Set(false),
            created_at: Set(now),
            updated_at: Set(now),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap();
    }

    async fn insert_member(
        db: &DatabaseConnection,
        user_id: &str,
        app_id: &str,
        permissions: RolePermissions,
    ) {
        let now = chrono::DateTime::from_timestamp(1_800_000_000, 0)
            .unwrap()
            .fixed_offset();
        let role_id = format!("role-{user_id}-{app_id}");
        role::ActiveModel {
            id: Set(role_id.clone()),
            app_id: Set(Some(app_id.into())),
            name: Set("Test".into()),
            description: Set(None),
            attributes: Set(None),
            permissions: Set(permissions.bits()),
            created_at: Set(now),
            updated_at: Set(now),
        }
        .insert(db)
        .await
        .unwrap();
        membership::ActiveModel {
            id: Set(format!("mem-{user_id}-{app_id}")),
            user_id: Set(user_id.into()),
            app_id: Set(app_id.into()),
            role_id: Set(role_id),
            joined_via: Set(None),
            created_at: Set(now),
            updated_at: Set(now),
        }
        .insert(db)
        .await
        .unwrap();
    }

    fn profile_app(id: &str) -> ProfileApp {
        ProfileApp::new(id.into())
    }

    #[tokio::test]
    async fn allows_free_public_apps_without_app_admin_membership() {
        let db = setup_db().await;
        insert_app(&db, "pub-app", Visibility::Public, Status::Active, 0, None).await;

        let approvals = validate_template_apps_and_approvals(
            &db,
            "hub-admin",
            &[profile_app("pub-app")],
            &[],
            "2026-12-10T00:00:00Z",
        )
        .await
        .unwrap();
        assert!(approvals.is_empty());
    }

    #[tokio::test]
    async fn request_access_app_requires_app_admin_approval() {
        let db = setup_db().await;
        insert_app(
            &db,
            "req-app",
            Visibility::PublicRequestAccess,
            Status::Active,
            0,
            None,
        )
        .await;
        insert_member(&db, "app-admin", "req-app", RolePermissions::Admin).await;

        let err = validate_template_apps_and_approvals(
            &db,
            "hub-admin",
            &[profile_app("req-app")],
            &[],
            "2026-12-10T00:00:00Z",
        )
        .await
        .unwrap_err();
        assert_eq!(err.status(), axum::http::StatusCode::FORBIDDEN);

        let approvals = validate_template_apps_and_approvals(
            &db,
            "app-admin",
            &[profile_app("req-app")],
            &[],
            "2026-12-10T00:00:00Z",
        )
        .await
        .unwrap();
        assert_eq!(approvals.len(), 1);
        assert_eq!(approvals[0].app_id, "req-app");
    }

    #[tokio::test]
    async fn rejects_paid_inactive_or_bot_workspace_apps() {
        let db = setup_db().await;
        insert_app(
            &db,
            "paid-app",
            Visibility::Public,
            Status::Active,
            500,
            None,
        )
        .await;
        insert_app(
            &db,
            "inactive-app",
            Visibility::Public,
            Status::Inactive,
            0,
            None,
        )
        .await;
        insert_app(
            &db,
            "bot-app",
            Visibility::Private,
            Status::Active,
            0,
            Some("bot-1"),
        )
        .await;

        assert!(
            validate_template_apps_and_approvals(
                &db,
                "hub-admin",
                &[profile_app("paid-app")],
                &[],
                "2026-12-10T00:00:00Z",
            )
            .await
            .is_err()
        );

        assert!(
            validate_template_apps_and_approvals(
                &db,
                "hub-admin",
                &[profile_app("inactive-app")],
                &[],
                "2026-12-10T00:00:00Z",
            )
            .await
            .is_err()
        );

        assert!(
            validate_template_apps_and_approvals(
                &db,
                "hub-admin",
                &[profile_app("bot-app")],
                &[],
                "2026-12-10T00:00:00Z",
            )
            .await
            .is_err()
        );
    }

    #[tokio::test]
    async fn private_app_requires_admin_or_valid_existing_approval() {
        let db = setup_db().await;
        insert_app(
            &db,
            "priv-app",
            Visibility::Private,
            Status::Active,
            0,
            None,
        )
        .await;
        insert_member(&db, "app-admin", "priv-app", RolePermissions::Admin).await;
        insert_member(&db, "plain-member", "priv-app", RolePermissions::ReadFiles).await;

        let err = validate_template_apps_and_approvals(
            &db,
            "plain-member",
            &[profile_app("priv-app")],
            &[],
            "2026-12-10T00:00:00Z",
        )
        .await
        .unwrap_err();
        assert_eq!(err.status(), axum::http::StatusCode::FORBIDDEN);

        let approvals = validate_template_apps_and_approvals(
            &db,
            "app-admin",
            &[profile_app("priv-app")],
            &[],
            "2026-12-10T00:00:00Z",
        )
        .await
        .unwrap();
        assert_eq!(
            approvals,
            vec![TemplateAppApproval {
                app_id: "priv-app".into(),
                approved_by: "app-admin".into(),
                approved_at: "2026-12-10T00:00:00Z".into(),
            }]
        );

        let preserved = validate_template_apps_and_approvals(
            &db,
            "other-hub-admin",
            &[profile_app("priv-app")],
            &approvals,
            "2026-12-11T00:00:00Z",
        )
        .await
        .unwrap();
        assert_eq!(preserved, approvals);
    }
}
