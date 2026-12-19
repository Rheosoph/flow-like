use super::{
    Ctx, Effect, Tool, confirm, err, operation, operation_object, optional_string, required,
    session, signed_in_session, string, tool, ui_bridge, unknown_operation, with_query,
};
use crate::{
    functions::settings::profiles::{self as store, ProfileAppUpdateOperation},
    profile::UserProfile,
};
use flow_like::profile::{ConnectionMode, Profile, ProfileApp};
use reqwest::Method;
use serde_json::{Map, Value, json};
use std::time::Duration;

const PROFILE_OPERATIONS: &[&str] = &[
    "list",
    "get_current",
    "templates",
    "create",
    "update",
    "switch",
    "delete",
    "set_icon",
    "clear_icon",
];
const PROFILE_READS: &[&str] = &["list", "get_current", "templates"];
const APP_OPERATIONS: &[&str] = &[
    "list",
    "add",
    "remove",
    "pin",
    "unpin",
    "favorite",
    "unfavorite",
    "reorder",
    "list_hidden_bots",
    "hide_bot",
    "show_bot",
    "list_pinned_bots",
    "pin_bot",
    "unpin_bot",
    "list_shortcuts",
    "add_shortcut",
    "update_shortcut",
    "remove_shortcut",
    "reorder_shortcuts",
];
const APP_READS: &[&str] = &[
    "list",
    "list_hidden_bots",
    "list_pinned_bots",
    "list_shortcuts",
];
const SHORTCUT_TIMEOUT: Duration = Duration::from_secs(30);
const HOME_OPERATIONS: &[&str] = &["get", "set", "reset", "defaults"];
const HOME_READS: &[&str] = &["get", "defaults"];

fn now() -> String {
    chrono::Utc::now().to_rfc3339()
}

fn profile_view(profile: &UserProfile) -> Value {
    let hub = &profile.hub_profile;
    let mut value = serde_json::to_value(hub).unwrap_or_default();
    if let Some(object) = value.as_object_mut() {
        object.remove("custom_bits");
        object.insert(
            "custom_bit_ids".into(),
            json!(
                hub.custom_bits
                    .iter()
                    .map(|bit| &bit.0.id)
                    .collect::<Vec<_>>()
            ),
        );
        object.insert(
            "execution_settings".into(),
            json!({
                "gpu_mode": profile.execution_settings.gpu_mode,
                "max_context_size": profile.execution_settings.max_context_size,
            }),
        );
    }
    value
}

fn profile_summary(profile: &UserProfile, current_id: &str) -> Value {
    let hub = &profile.hub_profile;
    json!({
        "id": hub.id,
        "name": hub.name,
        "description": hub.description,
        "current": hub.id == current_id,
        "app_count": hub.apps.as_ref().map_or(0, Vec::len),
        "model_count": hub.bits.len() + hub.custom_bits.len(),
        "hub": hub.hub,
    })
}

async fn all_profiles(ctx: &Ctx) -> Result<std::collections::HashMap<String, UserProfile>, String> {
    store::get_profiles(ctx.app.clone()).await.map_err(err)
}

async fn current(ctx: &Ctx) -> Result<UserProfile, String> {
    store::get_current_profile(ctx.app.clone())
        .await
        .map_err(err)
}

pub(super) async fn target_profile(ctx: &Ctx, args: &Value) -> Result<UserProfile, String> {
    match string(args, "profile_id", "profileId") {
        None => current(ctx).await,
        Some(id) => all_profiles(ctx)
            .await?
            .remove(id)
            .ok_or_else(|| format!("No profile with id '{id}'. Use profiles list.")),
    }
}

fn string_list(value: &Value, field: &str) -> Result<Vec<String>, String> {
    serde_json::from_value(value.clone())
        .map_err(|error| format!("{field} must be an array of strings: {error}"))
}

fn overlay_settings(profile: &mut UserProfile, args: &Value) -> Result<Vec<&'static str>, String> {
    let mut changed = Vec::new();
    let hub = &mut profile.hub_profile;
    if let Some(name) = args.get("name") {
        hub.name = valid_name(name)?;
        changed.push("name");
    }
    if let Some(description) = args.get("description") {
        hub.description = match description {
            Value::Null => None,
            Value::String(text) => Some(text.clone()),
            other => {
                return Err(format!(
                    "description must be a string or null, got {other}."
                ));
            }
        };
        changed.push("description");
    }
    if let Some(interests) = args.get("interests") {
        hub.interests = string_list(interests, "interests")?;
        changed.push("interests");
    }
    if let Some(tags) = args.get("tags") {
        hub.tags = string_list(tags, "tags")?;
        changed.push("tags");
    }
    if let Some(theme) = args.get("theme") {
        hub.theme = (!theme.is_null()).then(|| theme.clone());
        changed.push("theme");
    }
    if let Some(mode) = args.get("connection_mode") {
        hub.settings.connection_mode = serde_json::from_value::<ConnectionMode>(mode.clone())
            .map_err(|_| {
                format!(
                    "connection_mode '{mode}' is not valid; use default, straight, step, smoothstep or simplebezier."
                )
            })?;
        changed.push("connection_mode");
    }
    if let Some(gpu) = args.get("gpu_mode") {
        profile.execution_settings.gpu_mode = gpu
            .as_bool()
            .ok_or_else(|| format!("gpu_mode must be a boolean, got {gpu}."))?;
        changed.push("gpu_mode");
    }
    if let Some(size) = args.get("max_context_size") {
        profile.execution_settings.max_context_size = size.as_u64().ok_or_else(|| {
            format!("max_context_size must be a non-negative integer, got {size}.")
        })? as usize;
        changed.push("max_context_size");
    }
    Ok(changed)
}

fn valid_name(name: &Value) -> Result<String, String> {
    let trimmed = name.as_str().map(str::trim).unwrap_or_default();
    if trimmed.is_empty() || trimmed.chars().count() > 100 {
        return Err(format!(
            "name must be a string of 1 to 100 characters, got {name}."
        ));
    }
    Ok(trimmed.to_owned())
}

fn blank_profile(name: &str, description: Option<String>, current: &UserProfile) -> UserProfile {
    let template = &current.hub_profile;
    let stamp = now();
    let mut profile = Profile {
        name: name.to_owned(),
        description,
        hub: template.hub.clone(),
        secure: template.secure,
        hubs: template.hubs.clone(),
        settings: template.settings.clone(),
        created: stamp.clone(),
        updated: stamp.clone(),
        ..Profile::default()
    };
    if profile.hubs.is_empty() && !profile.hub.is_empty() {
        profile.hubs = vec![profile.hub.clone()];
    }
    let mut user = UserProfile::new(profile);
    user.execution_settings = current.execution_settings.clone();
    user.created = stamp.clone();
    user.updated = stamp;
    user
}

fn from_template_response(response: &Value, hub: &str) -> Result<UserProfile, String> {
    let online = response
        .get("profile")
        .ok_or("The hub's from-template answer has no profile.")?;
    let field = |key: &str| online.get(key).cloned().unwrap_or(Value::Null);
    let list = |key: &str| match online.get(key) {
        Some(Value::Array(items)) => Value::Array(items.clone()),
        _ => json!([]),
    };
    let created = field("created_at");
    let updated = field("updated_at");
    let local = json!({
        "hub_profile": {
            "id": field("id"),
            "name": field("name"),
            "description": field("description"),
            "icon": field("icon"),
            "thumbnail": field("thumbnail"),
            "interests": list("interests"),
            "tags": list("tags"),
            "theme": field("theme"),
            "home_layout": field("home_layout"),
            "home_default_id": field("home_default_id"),
            "hidden_bots": list("hidden_bots"),
            "pinned_bots": list("pinned_bots"),
            "bits": list("bit_ids"),
            "apps": list("apps"),
            "shortcuts": [],
            "hub": hub,
            "hubs": [hub],
            "secure": hub.starts_with("https://"),
            "settings": online.get("settings").cloned().unwrap_or_else(|| json!({"connection_mode": "simplebezier"})),
            "created": created,
            "updated": updated,
        },
        "execution_settings": {"gpu_mode": true, "max_context_size": 32000},
        "created": created,
        "updated": updated,
    });
    serde_json::from_value(local)
        .map_err(|error| format!("The hub's template profile could not be read: {error}"))
}

async fn create_from_template(
    ctx: &Ctx,
    args: &Value,
    template_id: &str,
) -> Result<UserProfile, String> {
    let session = signed_in_session(ctx).await?;
    let mut body = Map::new();
    body.insert("template_id".into(), json!(template_id));
    body.insert("hub".into(), json!(session.hub));
    if let Some(name) = optional_string(args, "name") {
        body.insert("name".into(), json!(name));
    }
    if let Some(description) = args.get("description").and_then(Value::as_str) {
        body.insert("description".into(), json!(description));
    }
    let response = session
        .request(
            Method::POST,
            "profile/from-template",
            Some(&Value::Object(body)),
        )
        .await?;
    let profile = from_template_response(&response, &session.hub)?;
    let created_bots = response
        .get("created_bots")
        .and_then(Value::as_array)
        .map(|bots| {
            bots.iter()
                .filter_map(|bot| bot.get("id").and_then(Value::as_str).map(str::to_owned))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let saved = store::upsert_profile(ctx.app.clone(), profile)
        .await
        .map_err(err)?;
    hide_bots_elsewhere(ctx, &saved.hub_profile.id, &created_bots).await;
    Ok(saved)
}

async fn hide_bots_elsewhere(ctx: &Ctx, keep_id: &str, bot_ids: &[String]) {
    if bot_ids.is_empty() {
        return;
    }
    let Ok(profiles) = all_profiles(ctx).await else {
        return;
    };
    for (id, profile) in profiles.iter().filter(|(id, _)| id.as_str() != keep_id) {
        let mut hidden = profile.hub_profile.hidden_bots.clone();
        let missing = bot_ids
            .iter()
            .filter(|bot| !hidden.contains(bot))
            .cloned()
            .collect::<Vec<_>>();
        hidden.extend(missing);
        if hidden.len() != profile.hub_profile.hidden_bots.len()
            && let Err(error) =
                store::profile_update_hidden_bots(ctx.app.clone(), id.clone(), hidden).await
        {
            tracing::debug!("Local MCP: bots of template profile not hidden in {id}: {error}");
        }
    }
}

async fn profiles_tool(ctx: Ctx, args: Value) -> Result<Value, String> {
    match operation(&args)? {
        "list" => {
            let current_id = current(&ctx).await?.hub_profile.id;
            let mut profiles = all_profiles(&ctx)
                .await?
                .values()
                .map(|profile| profile_summary(profile, &current_id))
                .collect::<Vec<_>>();
            profiles.sort_by_key(|profile| profile["name"].as_str().unwrap_or_default().to_owned());
            Ok(json!({"current_profile_id": current_id, "profiles": profiles}))
        }
        "get_current" => Ok(profile_view(&current(&ctx).await?)),
        "templates" => {
            let templates = session(&ctx)
                .await?
                .request(Method::GET, "info/profiles", None)
                .await?;
            Ok(json!({"templates": templates}))
        }
        "create" => create(&ctx, &args).await,
        "update" => {
            let mut profile = target_profile(&ctx, &args).await?;
            let changed = overlay_settings(&mut profile, &args)?;
            if changed.is_empty() {
                return Err("Nothing to update. Pass at least one of: name, description, interests, tags, theme, connection_mode, gpu_mode, max_context_size.".into());
            }
            let saved = store::update_profile_settings(ctx.app.clone(), profile)
                .await
                .map_err(err)?;
            ui_bridge::profiles_changed(&ctx.app);
            Ok(json!({"status": "ok", "updated": changed, "profile": profile_view(&saved)}))
        }
        "set_icon" => {
            let profile_id = target_profile(&ctx, &args).await?.hub_profile.id;
            let path = required(&args, "path", "path")?;
            let path = std::path::Path::new(&path);
            if !path.is_absolute() {
                return Err(format!(
                    "path must be an absolute path to a png, jpg, jpeg or webp file, got '{}'.",
                    path.display()
                ));
            }
            let icon = store::apply_profile_image(&ctx.app, &profile_id, path)
                .await
                .map_err(err)?;
            ui_bridge::profiles_changed(&ctx.app);
            Ok(json!({"status": "ok", "profile_id": profile_id, "icon": icon}))
        }
        "clear_icon" => {
            let profile_id = target_profile(&ctx, &args).await?.hub_profile.id;
            store::clear_profile_image(&ctx.app, &profile_id)
                .await
                .map_err(err)?;
            ui_bridge::profiles_changed(&ctx.app);
            Ok(json!({"status": "ok", "profile_id": profile_id, "icon": null}))
        }
        "switch" => {
            let id = required(&args, "profile_id", "profileId")?;
            let profile = store::set_current_profile(ctx.app.clone(), id)
                .await
                .map_err(err)?;
            ui_bridge::profiles_changed(&ctx.app);
            Ok(json!({
                "status": "ok",
                "current_profile_id": profile.hub_profile.id,
                "note": "Every later MCP call now acts on this profile.",
            }))
        }
        "delete" => delete(&ctx, &args).await,
        other => Err(unknown_operation("profiles", other)),
    }
}

async fn create(ctx: &Ctx, args: &Value) -> Result<Value, String> {
    let saved = if let Some(template_id) = string(args, "template_id", "templateId") {
        create_from_template(ctx, args, template_id).await?
    } else {
        let name = valid_name(args.get("name").unwrap_or(&Value::Null))?;
        let mut profile = blank_profile(
            &name,
            args.get("description")
                .and_then(Value::as_str)
                .map(str::to_owned),
            &current(ctx).await?,
        );
        overlay_settings(&mut profile, args)?;
        store::upsert_profile(ctx.app.clone(), profile)
            .await
            .map_err(err)?
    };
    ui_bridge::profiles_changed(&ctx.app);
    Ok(json!({
        "status": "ok",
        "profile": profile_view(&saved),
        "note": "The profile was created but not switched to; use switch to act on it.",
    }))
}

async fn delete(ctx: &Ctx, args: &Value) -> Result<Value, String> {
    let id = required(args, "profile_id", "profileId")?;
    confirm(args, &id, "profile id")?;
    let profiles = all_profiles(ctx).await?;
    let target = profiles
        .get(&id)
        .ok_or_else(|| format!("No profile with id '{id}'. Nothing was deleted."))?;
    if profiles.len() <= 1 {
        return Err("This is the last profile; at least one profile must remain.".into());
    }
    let deleted_hub = target.hub_profile.hub.clone();
    let session = session(ctx).await?;
    let mut hub_deleted = false;
    if session.subject.is_some() && target.hub_profile.hub == session.profile.hub {
        match session
            .request(
                Method::DELETE,
                &format!("profile/{}", super::segment(&id)),
                None,
            )
            .await
        {
            Ok(_) => hub_deleted = true,
            Err(error) if error.contains("404") => {}
            Err(error) => {
                return Err(format!(
                    "Deleting profile '{id}' on the hub failed, so it was kept locally: {error}"
                ));
            }
        }
    }
    let current_id = session.profile.id.clone();
    if current_id == id {
        let next = profiles
            .keys()
            .find(|other| **other != id)
            .cloned()
            .ok_or("No other profile to switch to.")?;
        store::set_current_profile(ctx.app.clone(), next)
            .await
            .map_err(err)?;
    }
    store::delete_profile(ctx.app.clone(), id.clone())
        .await
        .map_err(err)?;
    ui_bridge::profile_deleted(&ctx.app, &id, &deleted_hub);
    Ok(json!({"status": "ok", "deleted_profile_id": id, "hub_deleted": hub_deleted}))
}

fn apply_app_change(
    existing: Option<&ProfileApp>,
    app_id: &str,
    operation: &str,
    list: Option<&str>,
    order: Option<i32>,
) -> Result<ProfileApp, String> {
    let mut app = existing
        .cloned()
        .unwrap_or_else(|| ProfileApp::new(app_id.to_owned()));
    match operation {
        "add" => {}
        "pin" => {
            app.pinned = true;
            app.pinned_order = order.or(app.pinned_order);
        }
        "unpin" => {
            app.pinned = false;
            app.pinned_order = None;
        }
        "favorite" => {
            app.favorite = true;
            app.favorite_order = order.or(app.favorite_order);
        }
        "unfavorite" => {
            app.favorite = false;
            app.favorite_order = None;
        }
        "reorder" => {
            let order = order.ok_or("reorder requires order (integer position).")?;
            match list {
                Some("pinned") if app.pinned => app.pinned_order = Some(order),
                Some("favorite") if app.favorite => app.favorite_order = Some(order),
                Some("pinned" | "favorite") => {
                    return Err(format!(
                        "App '{app_id}' is not in that list; pin or favorite it first."
                    ));
                }
                _ => return Err("reorder requires list: 'pinned' or 'favorite'.".into()),
            }
        }
        other => return Err(unknown_operation("profile_apps", other)),
    }
    Ok(app)
}

fn changed_hidden_bots(current: &[String], operation: &str, bot_id: &str) -> Vec<String> {
    let mut hidden = current
        .iter()
        .filter(|id| id.as_str() != bot_id)
        .cloned()
        .collect::<Vec<_>>();
    if operation == "hide_bot" {
        hidden.push(bot_id.to_owned());
    }
    hidden
}

fn changed_pinned_bots(current: &[String], operation: &str, bot_id: &str) -> Vec<String> {
    let mut pinned = current
        .iter()
        .filter(|id| id.as_str() != bot_id)
        .cloned()
        .collect::<Vec<_>>();
    if operation == "pin_bot" {
        pinned.push(bot_id.to_owned());
    }
    pinned
}

fn shortcut_action(operation: &str) -> Option<&'static str> {
    match operation {
        "list_shortcuts" => Some("list"),
        "add_shortcut" => Some("add"),
        "update_shortcut" => Some("update"),
        "remove_shortcut" => Some("remove"),
        "reorder_shortcuts" => Some("reorder"),
        _ => None,
    }
}

fn shortcut_request(action: &str, profile_id: &str, args: &Value) -> Value {
    let mut request = Map::new();
    request.insert("action".into(), json!(action));
    request.insert("profile_id".into(), json!(profile_id));
    for key in [
        "shortcut_id",
        "label",
        "path",
        "app_id",
        "icon",
        "shortcut_ids",
    ] {
        if let Some(value) = args.get(key) {
            request.insert(key.into(), value.clone());
        }
    }
    Value::Object(request)
}

async fn profile_apps_tool(ctx: Ctx, args: Value) -> Result<Value, String> {
    let operation = operation(&args)?;
    let profile = target_profile(&ctx, &args).await?;
    let profile_id = profile.hub_profile.id.clone();
    if let Some(action) = shortcut_action(operation) {
        let request = shortcut_request(action, &profile_id, &args);
        let reply =
            ui_bridge::call(&ctx.app, "profile.shortcuts", request, SHORTCUT_TIMEOUT).await?;
        if action != "list" {
            ui_bridge::profiles_changed(&ctx.app);
        }
        return Ok(reply);
    }
    match operation {
        "list" => Ok(json!({
            "profile_id": profile_id,
            "apps": profile.hub_profile.apps.clone().unwrap_or_default(),
        })),
        "list_hidden_bots" => Ok(json!({
            "profile_id": profile_id,
            "hidden_bots": profile.hub_profile.hidden_bots,
        })),
        "list_pinned_bots" => Ok(json!({
            "profile_id": profile_id,
            "pinned_bots": profile.hub_profile.pinned_bots,
        })),
        "pin_bot" | "unpin_bot" => {
            let bot_id = required(&args, "bot_id", "botId")?;
            let pinned = changed_pinned_bots(&profile.hub_profile.pinned_bots, operation, &bot_id);
            let pinned =
                store::profile_update_pinned_bots(ctx.app.clone(), profile_id.clone(), pinned)
                    .await
                    .map_err(err)?;
            ui_bridge::profiles_changed(&ctx.app);
            Ok(json!({"status": "ok", "profile_id": profile_id, "pinned_bots": pinned}))
        }
        "hide_bot" | "show_bot" => {
            let bot_id = required(&args, "bot_id", "botId")?;
            let hidden = changed_hidden_bots(&profile.hub_profile.hidden_bots, operation, &bot_id);
            let hidden =
                store::profile_update_hidden_bots(ctx.app.clone(), profile_id.clone(), hidden)
                    .await
                    .map_err(err)?;
            ui_bridge::profiles_changed(&ctx.app);
            Ok(json!({"status": "ok", "profile_id": profile_id, "hidden_bots": hidden}))
        }
        "remove" => {
            let app_id = required(&args, "target_app", "targetApp")?;
            let listed = profile
                .hub_profile
                .apps
                .as_ref()
                .is_some_and(|apps| apps.iter().any(|app| app.app_id == app_id));
            if !listed {
                return Ok(
                    json!({"status": "not_in_profile", "profile_id": profile_id, "app_id": app_id}),
                );
            }
            store::profile_update_app(
                ctx.app.clone(),
                profile,
                ProfileApp::new(app_id.clone()),
                ProfileAppUpdateOperation::Remove,
            )
            .await
            .map_err(err)?;
            ui_bridge::profiles_changed(&ctx.app);
            Ok(json!({"status": "ok", "profile_id": profile_id, "removed_app_id": app_id}))
        }
        _ => {
            let app_id = required(&args, "target_app", "targetApp")?;
            let existing = profile
                .hub_profile
                .apps
                .as_ref()
                .and_then(|apps| apps.iter().find(|app| app.app_id == app_id));
            let order = args
                .get("order")
                .and_then(Value::as_i64)
                .map(|order| order as i32);
            let app = apply_app_change(
                existing,
                &app_id,
                operation,
                string(&args, "list", "list"),
                order,
            )?;
            store::profile_update_app(
                ctx.app.clone(),
                profile,
                app.clone(),
                ProfileAppUpdateOperation::Upsert,
            )
            .await
            .map_err(err)?;
            ui_bridge::profiles_changed(&ctx.app);
            Ok(json!({"status": "ok", "profile_id": profile_id, "app": app}))
        }
    }
}

async fn profile_home_tool(ctx: Ctx, args: Value) -> Result<Value, String> {
    let operation = operation(&args)?;
    let profile = target_profile(&ctx, &args).await?;
    let profile_id = profile.hub_profile.id.clone();
    match operation {
        "get" => Ok(json!({
            "profile_id": profile_id,
            "home_layout": profile.hub_profile.home_layout,
            "home_default_id": profile.hub_profile.home_default_id,
        })),
        "defaults" => {
            let path = with_query(
                "info/home-defaults",
                &[(
                    "default_id",
                    optional_string(&args, "default_id")
                        .or(profile.hub_profile.home_default_id.clone()),
                )],
            );
            session(&ctx).await?.request(Method::GET, &path, None).await
        }
        "set" | "reset" => {
            let layout = if operation == "set" {
                let layout = args
                    .get("layout")
                    .filter(|layout| layout.is_object())
                    .ok_or("set requires layout (the home layout JSON object).")?;
                Some(layout.clone())
            } else {
                None
            };
            let saved =
                store::profile_update_home_layout(ctx.app.clone(), profile_id.clone(), layout)
                    .await
                    .map_err(err)?;
            ui_bridge::profiles_changed(&ctx.app);
            Ok(json!({"status": "ok", "profile_id": profile_id, "home_layout": saved.home_layout}))
        }
        other => Err(unknown_operation("profile_home", other)),
    }
}

pub(super) fn tools() -> Vec<Tool> {
    vec![
        tool(
            "profiles",
            Effect::ReadOps(PROFILE_READS),
            "Manage Flow-Like profiles (workspaces). Profiles are stored on this device and synced to the hub when signed in. Operations: list (all profiles with the current one flagged); get_current (full current profile, no secrets); templates (starter templates from the hub); create (name, optional description, interests, tags, theme, gpu_mode, max_context_size; or template_id to instantiate a hub starter template, which needs a signed-in account; the new profile is not switched to); update (profile_id optional, default current; only the passed fields change: name, description, interests, tags, theme, connection_mode, gpu_mode, max_context_size); switch (profile_id; every later MCP call then acts on that profile); delete (profile_id and confirm = the same id; also removes it on the hub when signed in; the last profile cannot be deleted); set_icon (profile_id optional, default current; path = absolute path to a png, jpg, jpeg or webp image file of at most 10 MB; the icon is copied into the app cache and uploaded to the hub by the profile sync when signed in; replies with the new icon value); clear_icon (profile_id optional; removes the icon).",
            operation_object(
                PROFILE_OPERATIONS,
                json!({
                    "profile_id": {"type": "string"},
                    "name": {"type": "string", "description": "1 to 100 characters."},
                    "description": {"type": ["string", "null"]},
                    "interests": {"type": "array", "items": {"type": "string"}},
                    "tags": {"type": "array", "items": {"type": "string"}},
                    "theme": {"description": "Theme JSON object, or null to clear."},
                    "connection_mode": {"type": "string", "enum": ["default", "straight", "step", "smoothstep", "simplebezier"]},
                    "gpu_mode": {"type": "boolean"},
                    "max_context_size": {"type": "integer", "minimum": 0, "description": "Tokens; 0 uses the default of 32000."},
                    "template_id": {"type": "string", "description": "Starter template id from the templates operation."},
                    "confirm": {"type": "string", "description": "delete: repeat the profile id."},
                    "path": {"type": "string", "description": "set_icon: absolute path to a png, jpg, jpeg or webp file, at most 10 MB."},
                }),
            ),
            profiles_tool,
        ),
        tool(
            "profile_apps",
            Effect::ReadOps(APP_READS),
            "Control which apps a profile shows and how they are ordered, plus which bots it hides and pins. All operations act on the current profile unless profile_id is given. Operations: list; add (target_app = the app id); remove (target_app; removes the app from the profile only, the app itself stays); pin, unpin, favorite, unfavorite (target_app, optional order); reorder (target_app, list = pinned or favorite, order = integer position); list_hidden_bots; hide_bot, show_bot (bot_id); list_pinned_bots; pin_bot, unpin_bot (bot_id: a custom bot's id or a built-in bot's system key; pinned bots are shown in the menu in the order they were pinned); shortcuts are the sidebar quick links of the profile: list_shortcuts; add_shortcut (label 1 to 100 characters, path = an in-app route starting with a single '/', such as /library/config?id=<app_id>, never a URL with a scheme; optional app_id = the app it belongs to, optional icon = an image URL, normally the app's icon; get app ids from list_apps or this tool's list); update_shortcut (shortcut_id from list_shortcuts, plus any of label, path, app_id, icon; null clears app_id or icon); remove_shortcut (shortcut_id); reorder_shortcuts (shortcut_ids = array of every shortcut id in the new order). Shortcut changes need the Flow-Like window to be open. Changes are stored locally and synced to the hub when signed in.",
            operation_object(
                APP_OPERATIONS,
                json!({
                    "profile_id": {"type": "string", "description": "Default: the current profile."},
                    "target_app": {"type": "string", "description": "App id from list_apps."},
                    "bot_id": {"type": "string"},
                    "list": {"type": "string", "enum": ["pinned", "favorite"]},
                    "order": {"type": "integer"},
                    "shortcut_id": {"type": "string", "description": "Shortcut id from list_shortcuts."},
                    "label": {"type": "string", "description": "Shortcut label, 1 to 100 characters."},
                    "path": {"type": "string", "description": "In-app route starting with a single '/', for example /library/config?id=<app_id>."},
                    "app_id": {"type": ["string", "null"], "description": "App the shortcut belongs to."},
                    "icon": {"type": ["string", "null"], "description": "Image URL shown on the shortcut."},
                    "shortcut_ids": {"type": "array", "items": {"type": "string"}, "description": "reorder_shortcuts: every shortcut id in the new order."},
                }),
            ),
            profile_apps_tool,
        ),
        tool(
            "profile_home",
            Effect::ReadOps(HOME_READS),
            "The Home page layout of a profile. Operations: get (layout and home_default_id; layout null means the default); set (layout = the home layout JSON object, validated); reset (back to the default layout); defaults (the hub's default home layout, optional default_id). Acts on the current profile unless profile_id is given.",
            operation_object(
                HOME_OPERATIONS,
                json!({
                    "profile_id": {"type": "string"},
                    "layout": {"type": "object"},
                    "default_id": {"type": "string"},
                }),
            ),
            profile_home_tool,
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user(name: &str) -> UserProfile {
        blank_profile(name, None, &UserProfile::new(Profile::default()))
    }

    #[test]
    fn schemas_list_every_operation_and_reads_are_listed_operations() {
        for (operations, reads) in [
            (PROFILE_OPERATIONS, PROFILE_READS),
            (APP_OPERATIONS, APP_READS),
            (HOME_OPERATIONS, HOME_READS),
        ] {
            assert!(reads.iter().all(|read| operations.contains(read)));
        }
        let all = tools();
        assert_eq!(all.len(), 3);
        for tool in all {
            assert_eq!(tool.schema["required"], json!(["operation"]));
            assert!(!Effect::read_only_for(
                &tool.effect,
                &json!({"operation": "delete"})
            ));
        }
    }

    #[test]
    fn partial_update_overlays_only_passed_fields() {
        let mut profile = user("Work");
        profile.hub_profile.tags = vec!["a".into()];
        let changed = overlay_settings(
            &mut profile,
            &json!({"name": " Home ", "gpu_mode": false, "connection_mode": "step", "max_context_size": 64000}),
        )
        .unwrap();
        assert_eq!(
            changed,
            ["name", "connection_mode", "gpu_mode", "max_context_size"]
        );
        assert_eq!(profile.hub_profile.name, "Home");
        assert_eq!(profile.hub_profile.tags, ["a"]);
        assert!(!profile.execution_settings.gpu_mode);
        assert_eq!(profile.execution_settings.max_context_size, 64000);
        assert!(overlay_settings(&mut profile, &json!({"connection_mode": "zigzag"})).is_err());
        assert!(overlay_settings(&mut profile, &json!({"tags": "x"})).is_err());
        assert!(overlay_settings(&mut profile, &json!({"name": "  "})).is_err());
        assert!(overlay_settings(&mut profile, &json!({"description": 5})).is_err());
        assert!(
            overlay_settings(&mut profile, &json!({}))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn blank_profile_inherits_hub_and_secure_from_the_current_profile() {
        let current = UserProfile::new(Profile {
            hub: "https://hub.example".into(),
            secure: false,
            ..Profile::default()
        });
        let profile = blank_profile("New", Some("d".into()), &current);
        assert_eq!(profile.hub_profile.name, "New");
        assert_eq!(profile.hub_profile.hub, "https://hub.example");
        assert!(!profile.hub_profile.secure);
        assert_eq!(profile.hub_profile.hubs, ["https://hub.example"]);
        assert!(!profile.hub_profile.created.is_empty());
    }

    #[test]
    fn app_flags_and_orders_change_per_operation() {
        let pinned = apply_app_change(None, "a", "pin", None, Some(2)).unwrap();
        assert!(pinned.pinned && pinned.pinned_order == Some(2));
        let both = apply_app_change(Some(&pinned), "a", "favorite", None, None).unwrap();
        assert!(both.pinned && both.favorite);
        let moved = apply_app_change(Some(&both), "a", "reorder", Some("pinned"), Some(5)).unwrap();
        assert_eq!(moved.pinned_order, Some(5));
        let unpinned = apply_app_change(Some(&moved), "a", "unpin", None, None).unwrap();
        assert!(!unpinned.pinned && unpinned.pinned_order.is_none() && unpinned.favorite);
        assert!(
            apply_app_change(Some(&unpinned), "a", "reorder", Some("pinned"), Some(1)).is_err()
        );
        assert!(apply_app_change(None, "a", "reorder", None, Some(1)).is_err());
    }

    #[test]
    fn hidden_bots_are_added_once_and_removed() {
        let hidden = changed_hidden_bots(&["a".into(), "b".into()], "hide_bot", "a");
        assert_eq!(hidden, ["b", "a"]);
        assert_eq!(changed_hidden_bots(&hidden, "show_bot", "b"), ["a"]);
    }

    #[test]
    fn template_response_becomes_a_local_profile() {
        let response = json!({"profile": {
            "id": "p1", "name": "Starter", "bit_ids": ["h:b"], "created_at": "t", "updated_at": "t",
        }});
        let profile = from_template_response(&response, "https://hub.example").unwrap();
        assert_eq!(profile.hub_profile.id, "p1");
        assert_eq!(profile.hub_profile.bits, ["h:b"]);
        assert!(profile.hub_profile.secure);
        assert!(from_template_response(&json!({}), "h").is_err());
    }

    #[test]
    fn profile_view_leaves_out_secret_carrying_custom_bits() {
        let view = profile_view(&user("x"));
        assert!(view.get("custom_bits").is_none());
        assert!(view["custom_bit_ids"].is_array());
    }

    #[test]
    fn shortcut_operations_forward_only_known_fields() {
        assert_eq!(shortcut_action("add_shortcut"), Some("add"));
        assert_eq!(shortcut_action("add"), None);
        let request = shortcut_request(
            "update",
            "p1",
            &json!({"shortcut_id": "s", "label": "L", "icon": null, "target_app": "x"}),
        );
        assert_eq!(
            request,
            json!({"action": "update", "profile_id": "p1", "shortcut_id": "s", "label": "L", "icon": null})
        );
    }
}
