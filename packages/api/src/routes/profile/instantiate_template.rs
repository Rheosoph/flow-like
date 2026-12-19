use crate::db::AsDbConflict;
use crate::{
    audit::TxnAudit,
    audit_branch_in, audit_in,
    db::coordination::coordinate,
    entity::{
        app, membership, profile,
        sea_orm_active_enums::{Status, Visibility},
        template_profile,
    },
    error::ApiError,
    middleware::jwt::AppUser,
    routes::{
        admin::profiles::upsert_profile_template::{
            TemplateAppApproval, deserialize_app_approvals, user_is_app_admin,
        },
        bots::{
            apps::attach_in,
            crud::{admit_new_bot, verify_decision_model},
            model::{Bot, CreateBotRequest},
            provision::new_bot_row,
            validation::create_settings,
        },
        profile::{get_profiles::ProfileResponse, sign_profile_image, validate_profile_name},
        user::ensure_user_exists,
    },
    state::AppState,
};
use axum::{Extension, Json, extract::State, http::StatusCode};
use flow_like::profile::{ProfileApp, TemplateBot};
use flow_like_types::{
    bot::{BotExecutionMode, BotLocation, BotModelPolicy},
    create_id,
    data_classification::DataSensitivity,
};
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, ExprTrait,
    QueryFilter,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use utoipa::ToSchema;

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct InstantiateProfileTemplateRequest {
    pub template_id: String,
    pub profile_id: Option<String>,
    pub name: Option<String>,
    pub description: Option<String>,
    pub hub: Option<String>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct InstantiateProfileTemplateResponse {
    pub profile: ProfileResponse,
    pub joined_app_ids: Vec<String>,
    pub already_member_app_ids: Vec<String>,
    pub skipped_app_ids: Vec<String>,
    pub created_bots: Vec<Bot>,
    pub skipped_bots: Vec<String>,
}

fn validate_requested_profile_id(profile_id: Option<&str>) -> Result<String, ApiError> {
    let Some(raw) = profile_id else {
        return Ok(create_id());
    };
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 200
        || !trimmed
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
    {
        return Err(ApiError::bad_request("Invalid profile ID"));
    }
    Ok(trimmed.to_string())
}

/// Errors that came from the database must abort the transaction: Postgres has
/// already failed it, and DSQL's commit-race retry only sees a propagated error.
fn is_db_error(err: &ApiError) -> bool {
    err.status().is_server_error() || err.db_conflict().is_some()
}

/// Parses each entry on its own, so one malformed entry skips only itself.
/// Returns the parsed entries and a label (`label_field`, else `#index`) per skipped one.
fn parse_template_entries<T: DeserializeOwned>(
    raw: Option<&Value>,
    template_id: &str,
    label_field: &str,
) -> (Vec<T>, Vec<String>) {
    let items = match raw {
        None | Some(Value::Null) => return (Vec::new(), Vec::new()),
        Some(Value::Array(items)) => items,
        Some(_) => {
            tracing::warn!(
                template_id,
                label_field,
                "Starter template list is not an array"
            );
            return (Vec::new(), Vec::new());
        }
    };
    let mut parsed = Vec::with_capacity(items.len());
    let mut skipped = Vec::new();
    for (index, item) in items.iter().enumerate() {
        match serde_json::from_value::<T>(item.clone()) {
            Ok(entry) => parsed.push(entry),
            Err(err) => {
                let label = item
                    .get(label_field)
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| format!("#{index}"));
                tracing::warn!(template_id, entry = %label, error = %err, "Skipping malformed starter template entry");
                skipped.push(label);
            }
        }
    }
    (parsed, skipped)
}

fn bot_request_from_template(spec: &TemplateBot, profile_id: &str) -> CreateBotRequest {
    let location = match spec.location.as_deref().map(str::trim) {
        Some("desktop") => BotLocation::Desktop,
        _ => BotLocation::Server,
    };
    let model = spec
        .model
        .as_ref()
        .and_then(|raw| serde_json::from_value::<BotModelPolicy>(raw.clone()).ok());
    let classification = spec
        .classification
        .as_ref()
        .and_then(|raw| serde_json::from_value::<DataSensitivity>(raw.clone()).ok());

    CreateBotRequest {
        name: spec.name.clone(),
        preset_id: spec.preset_id.clone(),
        description: spec.description.clone(),
        instructions: spec.instructions.clone(),
        appearance: spec.appearance.clone(),
        model,
        embedding_model: spec.embedding_model.clone(),
        stt_model: spec.stt_model.clone(),
        tts_model: spec.tts_model.clone(),
        image_model: spec.image_model.clone(),
        vision_model: spec.vision_model.clone(),
        subtask_model: spec.subtask_model.clone(),
        classification,
        capabilities: Some(spec.capabilities.clone()),
        profile_id: Some(profile_id.to_string()),
        location: Some(location),
        execution_mode: Some(BotExecutionMode::Native),
        device_id: None,
        others_can_invite: Some(spec.others_can_invite),
        others_daily_turns: None,
    }
}

struct InstantiationOutcome {
    profile: profile::Model,
    joined_app_ids: Vec<String>,
    already_member_app_ids: Vec<String>,
    skipped_app_ids: Vec<String>,
    created_bots: Vec<Bot>,
    skipped_bots: Vec<String>,
}

async fn instantiate_in_txn<C: ConnectionTrait>(
    txn: &C,
    sub: &str,
    default_hub_domain: &str,
    req: &InstantiateProfileTemplateRequest,
) -> Result<InstantiationOutcome, ApiError> {
    let template_id = req.template_id.trim();
    if template_id.is_empty() {
        return Err(ApiError::bad_request("template_id is required"));
    }

    let template = template_profile::Entity::find_by_id(template_id)
        .one(txn)
        .await?
        .ok_or_else(|| ApiError::not_found("Starter profile template not found"))?;

    let new_profile_id = validate_requested_profile_id(req.profile_id.as_deref())?;
    let existing = profile::Entity::find()
        .filter(
            profile::Column::UserId
                .eq(sub)
                .and(profile::Column::Id.eq(&new_profile_id)),
        )
        .one(txn)
        .await?;
    if existing.is_some() {
        return Err(ApiError::coded(
            StatusCode::CONFLICT,
            "PROFILE_EXISTS",
            "A profile with this ID already exists",
        ));
    }

    let (template_bots, malformed_bots) =
        parse_template_entries::<TemplateBot>(template.bots.as_ref(), &template.id, "name");

    let name = match req.name.as_deref() {
        Some(override_name) => validate_profile_name(override_name)?,
        None => validate_profile_name(&template.name)?,
    };
    let description = match &req.description {
        Some(desc) => {
            let trimmed = desc.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        }
        None => template.description.clone(),
    };
    let hub = req
        .hub
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            let t_hub = template.hub.trim();
            (!t_hub.is_empty()).then(|| t_hub.to_string())
        })
        .unwrap_or_else(|| {
            if default_hub_domain.is_empty() {
                "api.flow-like.com".to_string()
            } else {
                default_hub_domain.to_string()
            }
        });

    let (parsed_apps, malformed_apps) =
        parse_template_entries::<ProfileApp>(template.apps.as_ref(), &template.id, "app_id");
    let template_apps = {
        let mut seen_apps = HashSet::new();
        parsed_apps
            .into_iter()
            .filter(|app| !app.app_id.trim().is_empty() && seen_apps.insert(app.app_id.clone()))
            .collect::<Vec<_>>()
    };
    let approvals_by_id: HashMap<String, TemplateAppApproval> =
        deserialize_app_approvals(template.app_approvals.as_ref())
            .into_iter()
            .map(|entry| (entry.app_id.clone(), entry))
            .collect();

    let now = chrono::Utc::now().fixed_offset();
    let mut joined_app_ids = Vec::new();
    let mut already_member_app_ids = Vec::new();
    let mut skipped_app_ids = malformed_apps;
    let mut effective_profile_apps = Vec::new();

    if !template_apps.is_empty() {
        let app_ids: Vec<String> = template_apps.iter().map(|a| a.app_id.clone()).collect();
        let app_rows = app::Entity::find()
            .filter(app::Column::Id.is_in(app_ids.clone()))
            .all(txn)
            .await?;
        let apps_by_id: HashMap<String, app::Model> = app_rows
            .into_iter()
            .map(|row| (row.id.clone(), row))
            .collect();

        let existing_memberships = membership::Entity::find()
            .filter(
                membership::Column::UserId
                    .eq(sub)
                    .and(membership::Column::AppId.is_in(app_ids)),
            )
            .all(txn)
            .await?;
        let member_app_ids: HashSet<String> = existing_memberships
            .into_iter()
            .map(|row| row.app_id)
            .collect();

        for profile_app in template_apps {
            let Some(app_row) = apps_by_id.get(&profile_app.app_id) else {
                skipped_app_ids.push(profile_app.app_id);
                continue;
            };
            if app_row.status == Status::Inactive || app_row.bot_id.is_some() || app_row.price > 0 {
                skipped_app_ids.push(profile_app.app_id);
                continue;
            }
            let Some(default_role_id) = app_row.default_role_id.clone() else {
                skipped_app_ids.push(profile_app.app_id);
                continue;
            };

            if member_app_ids.contains(&app_row.id) {
                already_member_app_ids.push(app_row.id.clone());
                effective_profile_apps.push(profile_app);
                continue;
            }

            let authorized = match app_row.visibility {
                Visibility::Public => true,
                Visibility::Private | Visibility::PublicRequestAccess => {
                    if let Some(approval) = approvals_by_id.get(&app_row.id) {
                        user_is_app_admin(txn, &approval.approved_by, &app_row.id).await?
                    } else {
                        false
                    }
                }
                Visibility::Offline | Visibility::Prototype => false,
            };

            if !authorized {
                skipped_app_ids.push(profile_app.app_id);
                continue;
            }

            membership::ActiveModel {
                id: Set(create_id()),
                user_id: Set(sub.to_string()),
                app_id: Set(app_row.id.clone()),
                role_id: Set(default_role_id),
                joined_via: Set(Some(format!("profile_template:{}", template.id))),
                created_at: Set(now),
                updated_at: Set(now),
            }
            .insert(txn)
            .await?;

            joined_app_ids.push(app_row.id.clone());
            effective_profile_apps.push(profile_app);
        }
    }

    let apps_json: Vec<Value> = effective_profile_apps
        .iter()
        .map(serde_json::to_value)
        .collect::<Result<_, _>>()?;
    let mut hub_list: Vec<String> = template.hubs.clone().map(Into::into).unwrap_or_default();
    if hub_list.is_empty() || !hub_list.contains(&hub) {
        hub_list.push(hub.clone());
    }
    let hubs = hub_list.into();

    let inserted_profile = profile::ActiveModel {
        id: Set(new_profile_id.clone()),
        user_id: Set(sub.to_string()),
        name: Set(name),
        description: Set(description),
        icon: Set(template.icon.clone()),
        thumbnail: Set(template.thumbnail.clone()),
        interests: Set(template.interests.clone()),
        tags: Set(template.tags.clone()),
        theme: Set(template.theme.clone()),
        bit_ids: Set(template.bit_ids.clone()),
        apps: Set(Some(Value::Array(apps_json))),
        shortcuts: Set(Some(Value::Array(vec![]))),
        hidden_bots: Set(Some(vec![].into())),
        pinned_bots: Set(Some(vec![].into())),
        home_layout: Set(None),
        home_default_id: Set(Some(template.id.clone())),
        settings: Set(template.settings.clone()),
        hub: Set(hub),
        hubs: Set(Some(hubs)),
        created_at: Set(now),
        updated_at: Set(now),
        deleted_at: Set(None),
    }
    .insert(txn)
    .await?;

    let mut created_bots = Vec::new();
    let mut created_bot_ids = Vec::new();
    let mut skipped_bots = malformed_bots;

    for spec in &template_bots {
        let create_req = bot_request_from_template(spec, &new_profile_id);
        let Ok((preset_id, settings)) = create_settings(create_req) else {
            skipped_bots.push(spec.name.clone());
            continue;
        };
        if let Err(err) = verify_decision_model(txn, &settings).await {
            if is_db_error(&err) {
                return Err(err);
            }
            skipped_bots.push(spec.name.clone());
            continue;
        }
        if let Err(err) = admit_new_bot(txn, sub, settings.location).await {
            if is_db_error(&err) {
                return Err(err);
            }
            skipped_bots.push(spec.name.clone());
            continue;
        }
        let bot_row = new_bot_row(sub, None, preset_id, &settings, now)?;
        let inserted_bot = bot_row.insert(txn).await?;

        for app_id in &spec.app_ids {
            if let Err(err) = attach_in(txn, sub, &inserted_bot.id, app_id).await {
                if is_db_error(&err) {
                    return Err(err);
                }
                tracing::debug!(
                    bot_id = %inserted_bot.id,
                    app_id = %app_id,
                    error = %err,
                    "Skipping starter bot app attachment"
                );
            }
        }

        created_bot_ids.push(inserted_bot.id.clone());
        created_bots.push(Bot::from(inserted_bot));
    }

    if !created_bot_ids.is_empty() {
        let other_profiles = profile::Entity::find()
            .filter(
                profile::Column::UserId
                    .eq(sub)
                    .and(profile::Column::Id.ne(&new_profile_id))
                    .and(profile::Column::DeletedAt.is_null()),
            )
            .all(txn)
            .await?;

        for other in other_profiles {
            let mut hidden: Vec<String> = other
                .hidden_bots
                .clone()
                .map(Into::into)
                .unwrap_or_default();
            let mut changed = false;
            for bot_id in &created_bot_ids {
                if !hidden.contains(bot_id) {
                    hidden.push(bot_id.clone());
                    changed = true;
                }
            }
            if changed {
                let mut active: profile::ActiveModel = other.into();
                active.hidden_bots = Set(Some(hidden.into()));
                active.updated_at = Set(now);
                active.update(txn).await?;
            }
        }
    }

    Ok(InstantiationOutcome {
        profile: inserted_profile,
        joined_app_ids,
        already_member_app_ids,
        skipped_app_ids,
        created_bots,
        skipped_bots,
    })
}

#[utoipa::path(
    post,
    path = "/profile/from-template",
    tag = "profile",
    request_body = InstantiateProfileTemplateRequest,
    responses(
        (status = 200, description = "Profile instantiated from starter template", body = InstantiateProfileTemplateResponse),
        (status = 400, description = "Invalid request"),
        (status = 401, description = "Unauthorized"),
        (status = 404, description = "Template not found"),
        (status = 409, description = "Profile ID already exists")
    ),
    security(("bearer_auth" = []))
)]
#[tracing::instrument(name = "POST /profile/from-template", skip(state, user, req))]
pub async fn instantiate_template(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Json(req): Json<InstantiateProfileTemplateRequest>,
) -> Result<Json<InstantiateProfileTemplateResponse>, ApiError> {
    let sub = user.sub()?;
    ensure_user_exists(&state, &sub).await?;
    let default_hub_domain = state.platform_config.domain.clone();

    let audit = TxnAudit::resolve(&state, &user).await;

    let outcome = state
        .transaction(|txn| {
            let sub = sub.clone();
            let default_hub_domain = default_hub_domain.clone();
            let req = req.clone();
            let audit = audit.clone();
            Box::pin(async move {
                coordinate(txn, "bot-owner", &[&sub]).await?;
                let outcome = instantiate_in_txn(txn, &sub, &default_hub_domain, &req).await?;
                for app_id in &outcome.joined_app_ids {
                    audit_branch_in!(txn, audit, app_id, "membership.join", "membership", sub)?;
                }
                for bot in &outcome.created_bots {
                    audit_in!(
                        txn,
                        audit,
                        "bot.create",
                        "Bot",
                        bot.id,
                        serde_json::json!({
                            "capabilities": bot.capabilities,
                            "location": bot.location,
                            "preset_id": bot.preset_id,
                            "template_id": req.template_id,
                        })
                    )?;
                }
                Ok::<_, ApiError>(outcome)
            })
        })
        .await?;

    let p = outcome.profile;
    let icon = if let Some(icon_id) = &p.icon {
        sign_profile_image(&p.user_id, icon_id, &state).await.ok()
    } else {
        None
    };
    let thumbnail = if let Some(thumb_id) = &p.thumbnail {
        sign_profile_image(&p.user_id, thumb_id, &state).await.ok()
    } else {
        None
    };

    Ok(Json(InstantiateProfileTemplateResponse {
        profile: ProfileResponse {
            id: p.id,
            user_id: p.user_id,
            name: p.name,
            description: p.description,
            icon,
            thumbnail,
            interests: p.interests.map(Into::into),
            tags: p.tags.map(Into::into),
            theme: p.theme,
            bit_ids: p.bit_ids.map(Into::into),
            apps: p.apps,
            shortcuts: p.shortcuts,
            hidden_bots: p.hidden_bots.map(Into::into).unwrap_or_default(),
            pinned_bots: p.pinned_bots.map(Into::into).unwrap_or_default(),
            home_layout: p.home_layout,
            home_default_id: p.home_default_id,
            settings: p.settings,
            hub: p.hub,
            hubs: p.hubs.map(Into::into),
            created_at: p.created_at,
            updated_at: p.updated_at,
            deleted_at: p.deleted_at,
        },
        joined_app_ids: outcome.joined_app_ids,
        already_member_app_ids: outcome.already_member_app_ids,
        skipped_app_ids: outcome.skipped_app_ids,
        created_bots: outcome.created_bots,
        skipped_bots: outcome.skipped_bots,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        entity::{
            bit, bot, bot_app, membership, profile, role,
            sea_orm_active_enums::{ExecutionMode, Status, Visibility},
            template_profile,
        },
        permission::role_permission::RolePermissions,
    };
    use flow_like::profile::ProfileApp;
    use sea_orm::{
        ConnectOptions, Database, DatabaseConnection, EntityTrait, ExprTrait, Schema,
        sea_query::Table,
    };
    use serde_json::json;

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
            schema.create_table_from_entity(bit::Entity),
            schema.create_table_from_entity(bot::Entity),
            schema.create_table_from_entity(bot_app::Entity),
            schema.create_table_from_entity(membership::Entity),
            schema.create_table_from_entity(profile::Entity),
            schema.create_table_from_entity(role::Entity),
            schema.create_table_from_entity(template_profile::Entity),
        ] {
            let mut table = Table::create();
            table.table(source.get_table_name().unwrap().clone());
            for column in source.get_columns() {
                table.col(column.clone());
            }
            db.execute(&table).await.unwrap();
        }
        for statement in [
            r#"CREATE UNIQUE INDEX public."BotApp_pkey" ON "BotApp" ("botId", "appId")"#,
            r#"CREATE TABLE public."User" ("id" TEXT PRIMARY KEY, "tier" TEXT NOT NULL)"#,
        ] {
            db.execute_unprepared(statement).await.unwrap();
        }
        db
    }

    async fn insert_app(
        db: &DatabaseConnection,
        id: &str,
        visibility: Visibility,
        status: Status,
        price: i64,
    ) {
        let now = chrono::DateTime::from_timestamp(1_800_000_000, 0)
            .unwrap()
            .fixed_offset();
        role::ActiveModel {
            id: Set(format!("default-role-{id}")),
            app_id: Set(Some(id.into())),
            name: Set("Member".into()),
            description: Set(None),
            attributes: Set(None),
            permissions: Set(RolePermissions::ReadFiles.bits()),
            created_at: Set(now),
            updated_at: Set(now),
        }
        .insert(db)
        .await
        .unwrap();
        app::ActiveModel {
            id: Set(id.into()),
            status: Set(status),
            visibility: Set(visibility),
            execution_mode: Set(ExecutionMode::Any),
            default_role_id: Set(Some(format!("default-role-{id}"))),
            rating_sum: Set(0),
            rating_count: Set(0),
            download_count: Set(0),
            interactions_count: Set(0),
            total_size: Set(0),
            price: Set(price),
            allow_forking: Set(false),
            created_at: Set(now),
            updated_at: Set(now),
            ..Default::default()
        }
        .insert(db)
        .await
        .unwrap();
    }

    async fn insert_admin_member(db: &DatabaseConnection, user_id: &str, app_id: &str) {
        let now = chrono::DateTime::from_timestamp(1_800_000_000, 0)
            .unwrap()
            .fixed_offset();
        let role_id = format!("admin-role-{user_id}-{app_id}");
        role::ActiveModel {
            id: Set(role_id.clone()),
            app_id: Set(Some(app_id.into())),
            name: Set("Admin".into()),
            description: Set(None),
            attributes: Set(None),
            permissions: Set(RolePermissions::Admin.bits()),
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

    #[tokio::test]
    async fn instantiates_apps_and_bots_with_server_validation() {
        let db = setup_db().await;
        let now = chrono::DateTime::from_timestamp(1_800_000_000, 0)
            .unwrap()
            .fixed_offset();

        db.execute_unprepared(
            r#"INSERT INTO public."User" ("id", "tier") VALUES ('user-1', 'PRO')"#,
        )
        .await
        .unwrap();

        insert_app(&db, "pub-app", Visibility::Public, Status::Active, 0).await;
        insert_app(
            &db,
            "req-app",
            Visibility::PublicRequestAccess,
            Status::Active,
            0,
        )
        .await;
        insert_app(
            &db,
            "req-approved",
            Visibility::PublicRequestAccess,
            Status::Active,
            0,
        )
        .await;
        insert_app(&db, "priv-approved", Visibility::Private, Status::Active, 0).await;
        insert_app(&db, "priv-revoked", Visibility::Private, Status::Active, 0).await;
        insert_app(
            &db,
            "priv-unapproved",
            Visibility::Private,
            Status::Active,
            0,
        )
        .await;
        insert_app(&db, "paid-app", Visibility::Public, Status::Active, 100).await;

        insert_admin_member(&db, "app-admin", "priv-approved").await;
        insert_admin_member(&db, "app-admin", "req-approved").await;
        // "former-admin" has only ReadFiles (admin rights revoked since template save)
        let role_id = "demoted-role".to_string();
        role::ActiveModel {
            id: Set(role_id.clone()),
            app_id: Set(Some("priv-revoked".into())),
            name: Set("Member".into()),
            description: Set(None),
            attributes: Set(None),
            permissions: Set(RolePermissions::ReadFiles.bits()),
            created_at: Set(now),
            updated_at: Set(now),
        }
        .insert(&db)
        .await
        .unwrap();
        membership::ActiveModel {
            id: Set("mem-demoted".into()),
            user_id: Set("former-admin".into()),
            app_id: Set("priv-revoked".into()),
            role_id: Set(role_id),
            joined_via: Set(None),
            created_at: Set(now),
            updated_at: Set(now),
        }
        .insert(&db)
        .await
        .unwrap();

        // Pre-existing profile for the user that should have newly created starter bots hidden.
        profile::ActiveModel {
            id: Set("existing-profile".into()),
            user_id: Set("user-1".into()),
            name: Set("Existing".into()),
            description: Set(None),
            icon: Set(None),
            thumbnail: Set(None),
            interests: Set(None),
            tags: Set(None),
            theme: Set(None),
            bit_ids: Set(None),
            apps: Set(None),
            shortcuts: Set(None),
            hidden_bots: Set(Some(vec!["prehidden".to_string()].into())),
            pinned_bots: Set(None),
            home_layout: Set(None),
            home_default_id: Set(None),
            settings: Set(None),
            hub: Set("hub.example.com".into()),
            hubs: Set(None),
            created_at: Set(now),
            updated_at: Set(now),
            deleted_at: Set(None),
        }
        .insert(&db)
        .await
        .unwrap();

        let template_apps = vec![
            ProfileApp::new("pub-app".into()),
            ProfileApp::new("req-app".into()),
            ProfileApp::new("req-approved".into()),
            ProfileApp::new("priv-approved".into()),
            ProfileApp::new("priv-revoked".into()),
            ProfileApp::new("priv-unapproved".into()),
            ProfileApp::new("paid-app".into()),
        ];

        let approvals = vec![
            TemplateAppApproval {
                app_id: "req-approved".into(),
                approved_by: "app-admin".into(),
                approved_at: "2026-12-10T00:00:00Z".into(),
            },
            TemplateAppApproval {
                app_id: "priv-approved".into(),
                approved_by: "app-admin".into(),
                approved_at: "2026-12-10T00:00:00Z".into(),
            },
            TemplateAppApproval {
                app_id: "priv-revoked".into(),
                approved_by: "former-admin".into(),
                approved_at: "2026-12-10T00:00:00Z".into(),
            },
        ];

        let bots = vec![TemplateBot {
            id: "tpl-bot-1".into(),
            name: "Onboarding Guide".into(),
            preset_id: None,
            description: Some("Helps with onboarding".into()),
            instructions: Some("Guide new members".into()),
            appearance: json!({ "kind": "pip" }),
            model: None,
            embedding_model: None,
            stt_model: None,
            tts_model: None,
            image_model: None,
            vision_model: None,
            subtask_model: None,
            classification: None,
            capabilities: vec!["profile_apps".into()],
            location: Some("server".into()),
            others_can_invite: true,
            app_ids: vec!["pub-app".into(), "priv-approved".into()],
        }];

        template_profile::ActiveModel {
            id: Set("tpl-engineering".into()),
            name: Set("Engineering".into()),
            description: Set(Some("Starter setup".into())),
            icon: Set(Some("https://cdn.example.com/icon.png".into())),
            thumbnail: Set(None),
            interests: Set(Some(vec!["rust".to_string()].into())),
            tags: Set(Some(vec!["starter".to_string()].into())),
            theme: Set(Some(json!({ "name": "ocean", "primary": "#0066cc" }))),
            bit_ids: Set(Some(vec![].into())),
            apps: Set(Some(serde_json::to_value(&template_apps).unwrap())),
            bots: Set(Some(serde_json::to_value(&bots).unwrap())),
            app_approvals: Set(Some(serde_json::to_value(&approvals).unwrap())),
            settings: Set(Some(json!({}))),
            hub: Set("hub.example.com".into()),
            hubs: Set(Some(vec!["hub.example.com".to_string()].into())),
            secure: Set(false),
            created_at: Set(now),
            updated_at: Set(now),
        }
        .insert(&db)
        .await
        .unwrap();

        let outcome = instantiate_in_txn(
            &db,
            "user-1",
            "hub.example.com",
            &InstantiateProfileTemplateRequest {
                template_id: "tpl-engineering".into(),
                profile_id: Some("custom-prof-1".into()),
                name: Some("My Engineering".into()),
                description: None,
                hub: None,
            },
        )
        .await
        .unwrap();

        assert_eq!(outcome.profile.id, "custom-prof-1");
        assert_eq!(outcome.profile.name, "My Engineering");
        assert_eq!(
            outcome.profile.home_default_id.as_deref(),
            Some("tpl-engineering")
        );
        assert_eq!(
            outcome.joined_app_ids,
            vec!["pub-app", "req-approved", "priv-approved"]
        );
        assert_eq!(
            outcome.skipped_app_ids,
            vec!["req-app", "priv-revoked", "priv-unapproved", "paid-app"]
        );
        assert!(outcome.skipped_bots.is_empty());
        assert_eq!(outcome.created_bots.len(), 1);
        let created_bot = &outcome.created_bots[0];
        assert_eq!(created_bot.profile_id.as_deref(), Some("custom-prof-1"));
        assert_eq!(created_bot.name.as_deref(), Some("Onboarding Guide"));

        // Verify memberships were written with profile_template provenance.
        let mem = membership::Entity::find()
            .filter(
                membership::Column::UserId
                    .eq("user-1")
                    .and(membership::Column::AppId.eq("priv-approved")),
            )
            .one(&db)
            .await
            .unwrap()
            .expect("membership for approved private app");
        assert_eq!(
            mem.joined_via.as_deref(),
            Some("profile_template:tpl-engineering")
        );

        // Verify unapproved private app was NOT joined.
        let missing = membership::Entity::find()
            .filter(
                membership::Column::UserId
                    .eq("user-1")
                    .and(membership::Column::AppId.eq("priv-unapproved")),
            )
            .one(&db)
            .await
            .unwrap();
        assert!(missing.is_none());

        // Verify starter bot attachments succeeded for joined apps.
        let attachments = bot_app::Entity::find()
            .filter(bot_app::Column::BotId.eq(&created_bot.id))
            .all(&db)
            .await
            .unwrap();
        assert_eq!(attachments.len(), 2);

        // Verify existing profile now hides the newly created starter bot.
        let existing_profile =
            profile::Entity::find_by_id(("existing-profile".to_string(), "user-1".to_string()))
                .one(&db)
                .await
                .unwrap()
                .unwrap();
        let hidden: Vec<String> = existing_profile.hidden_bots.unwrap().into();
        assert_eq!(hidden, vec!["prehidden", &created_bot.id]);

        // Re-instantiating reports existing memberships in already_member_app_ids without errors.
        let second = instantiate_in_txn(
            &db,
            "user-1",
            "hub.example.com",
            &InstantiateProfileTemplateRequest {
                template_id: "tpl-engineering".into(),
                profile_id: Some("custom-prof-2".into()),
                name: None,
                description: None,
                hub: None,
            },
        )
        .await
        .unwrap();
        assert!(second.joined_app_ids.is_empty());
        assert_eq!(
            second.already_member_app_ids,
            vec!["pub-app", "req-approved", "priv-approved"]
        );
    }

    #[test]
    fn malformed_template_entries_skip_only_themselves() {
        let raw = json!([
            serde_json::to_value(ProfileApp::new("ok-app".into())).unwrap(),
            { "app_id": 5 },
            "not-an-object",
        ]);
        let (apps, skipped) = parse_template_entries::<ProfileApp>(Some(&raw), "tpl", "app_id");
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].app_id, "ok-app");
        assert_eq!(skipped, vec!["#1", "#2"]);

        let (none, none_skipped) =
            parse_template_entries::<ProfileApp>(Some(&Value::Null), "tpl", "app_id");
        assert!(none.is_empty() && none_skipped.is_empty());
    }

    #[test]
    fn external_image_url_preserves_http_urls() {
        assert_eq!(
            crate::routes::profile::external_image_url("https://cdn.example.com/a.png").as_deref(),
            Some("https://cdn.example.com/a.png")
        );
        assert_eq!(
            crate::routes::profile::external_image_url("avatar-123"),
            None
        );
    }
}
