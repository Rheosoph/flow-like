use super::{
    Ctx, Effect, Tool, boolean, confirm, err, limit, object, operation, operation_object,
    optional_string, required, segment, signed_in_session, string, to_json, tool,
    unknown_operation, with_query,
};
use crate::bot_channels::{BotChannels, bot_discord_get, bot_discord_remove, bot_discord_set};
use crate::bot_host::{
    AccountHost, BotHost,
    commands::{bot_host_cancel_turn, bot_host_turns},
    grant_commands::{
        local_bot_answer_approval, local_bot_delete_tool_grant, local_bot_put_tool_grant,
        local_bot_tool_grants,
    },
    task_commands::{
        local_bot_create_task, local_bot_delete_task, local_bot_tasks, local_bot_update_task,
    },
};
use crate::functions::ai::bot_memory_admin::{
    bot_memory_entities, bot_memory_entity_forget, bot_memory_entity_merge,
    bot_memory_entity_update, bot_memory_facts, bot_memory_forget, bot_memory_reset,
};
use crate::functions::local_bots::{
    LocalBots, delete_local_bot, local_bots_apps, local_bots_attach_app, local_bots_clone,
    local_bots_create, local_bots_delete_secret, local_bots_detach_app, local_bots_get,
    local_bots_list, local_bots_secrets, local_bots_set_app_restrictions, local_bots_set_secret,
    local_bots_update, local_inbox_conversation, local_inbox_conversations, local_inbox_create,
    local_inbox_entries, local_inbox_send,
};
use crate::state::TauriFlowLikeState;
use flow_like_local_bots::{BuiltInDeletion, LOCAL_OWNER_ID};
use reqwest::Method;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use std::time::{Duration, Instant};
use tauri::{Manager, State};

const BOT_READS: &[&str] = &[
    "list",
    "get",
    "list_apps",
    "list_tool_grants",
    "list_secrets",
    "get_discord",
];
const TASK_READS: &[&str] = &["list"];
const CHAT_READS: &[&str] = &["conversations", "read"];
const TURN_READS: &[&str] = &["list"];
const MEMORY_READS: &[&str] = &["facts", "entities"];

const CREATE_FIELDS: &[&str] = &[
    "name",
    "preset_id",
    "description",
    "instructions",
    "appearance",
    "model",
    "embedding_model",
    "stt_model",
    "tts_model",
    "image_model",
    "vision_model",
    "subtask_model",
    "classification",
    "capabilities",
    "profile_id",
    "location",
    "execution_mode",
    "device_id",
];
const UPDATE_FIELDS: &[&str] = &[
    "name",
    "description",
    "instructions",
    "appearance",
    "model",
    "embedding_model",
    "stt_model",
    "tts_model",
    "image_model",
    "vision_model",
    "subtask_model",
    "classification",
    "capabilities",
    "profile_id",
    "location",
    "execution_mode",
    "device_id",
    "calendar_wake",
];
const TASK_FIELDS: &[&str] = &[
    "kind",
    "at",
    "cron",
    "tz",
    "instruction",
    "title",
    "enabled",
    "monitoring",
    "place",
    "event",
];
const DISCORD_FIELDS: &[&str] = &[
    "enabled",
    "respond_to_mentions",
    "respond_to_dms",
    "channel_allow",
    "token",
];
const SUMMARY_FIELDS: &[&str] = &[
    "id",
    "name",
    "description",
    "system",
    "location",
    "capabilities",
    "updated_at",
];

const DEFAULT_WAIT_SECONDS: usize = 25;
const MAX_WAIT_SECONDS: usize = 100;

fn managed<'a, T: Send + Sync + 'static>(ctx: &'a Ctx, what: &str) -> Result<State<'a, T>, String> {
    ctx.app
        .try_state::<T>()
        .ok_or_else(|| format!("{what} is not available in this desktop session."))
}

fn local_bots(ctx: &Ctx) -> Result<State<'_, LocalBots>, String> {
    managed(ctx, "The local bot store")
}

fn flow_state(ctx: &Ctx) -> Result<State<'_, TauriFlowLikeState>, String> {
    managed(ctx, "The Flow-Like state")
}

async fn hub(ctx: &Ctx, method: Method, path: &str, body: Option<&Value>) -> Result<Value, String> {
    signed_in_session(ctx)
        .await?
        .request(method, path, body)
        .await
}

fn bot_path(bot_id: &str, suffix: &str) -> String {
    format!("bots/{}{suffix}", segment(bot_id))
}

async fn is_local(ctx: &Ctx, bot_id: &str) -> Result<bool, String> {
    match local_bots_get(local_bots(ctx)?, bot_id.to_owned()).await {
        Ok(found) => Ok(found.is_some()),
        Err(_) if is_signed_in(ctx).await => Ok(false),
        Err(error) => Err(err(error)),
    }
}

async fn is_signed_in(ctx: &Ctx) -> bool {
    signed_in_session(ctx).await.is_ok()
}

fn bot_id(args: &Value) -> Result<String, String> {
    required(args, "bot_id", "botId")
}

fn pick(args: &Value, fields: &[&str]) -> Map<String, Value> {
    fields
        .iter()
        .filter_map(|field| {
            args.get(*field)
                .map(|value| ((*field).to_owned(), value.clone()))
        })
        .collect()
}

fn parse<T: DeserializeOwned>(what: &str, value: Value) -> Result<T, String> {
    serde_json::from_value(value).map_err(|error| format!("Invalid {what}: {error}"))
}

fn create_body(args: &Value) -> Result<Value, String> {
    let mut fields = pick(args, CREATE_FIELDS);
    if string(args, "name", "name").is_none() {
        return Err("create requires name (1-64 characters).".into());
    }
    fields.entry("appearance").or_insert_with(|| json!({}));
    Ok(Value::Object(fields))
}

fn update_body(args: &Value) -> Result<Value, String> {
    let fields = pick(args, UPDATE_FIELDS);
    if fields.is_empty() {
        return Err(format!(
            "Nothing to update. Pass at least one of: {}. null clears a nullable field.",
            UPDATE_FIELDS.join(", ")
        ));
    }
    Ok(Value::Object(fields))
}

fn creates_on_account(requested: Option<&str>, signed_in: bool) -> Result<bool, String> {
    match requested {
        None => Ok(signed_in),
        Some("account") if signed_in => Ok(true),
        Some("account") => {
            Err("where=account needs a signed-in Flow-Like account on the current profile.".into())
        }
        Some("this_device") => Ok(false),
        Some(other) => Err(format!(
            "where must be 'account' or 'this_device', not '{other}'."
        )),
    }
}

fn placed(mut value: Value, place: &str) -> Value {
    if let Value::Object(map) = &mut value {
        map.insert("where".into(), json!(place));
    }
    value
}

fn summary(bot: &Value, place: &str) -> Value {
    let mut fields = Map::new();
    for field in SUMMARY_FIELDS {
        if let Some(value) = bot.get(*field) {
            fields.insert((*field).to_owned(), value.clone());
        }
    }
    placed(Value::Object(fields), place)
}

fn items_of(value: &Value, key: &str) -> Vec<Value> {
    value
        .as_array()
        .or_else(|| value.get(key).and_then(Value::as_array))
        .cloned()
        .unwrap_or_default()
}

fn entry_view(entry: &Value) -> Value {
    let mut view = Map::new();
    for field in ["id", "seq", "sender_id", "kind", "created_at", "cursor"] {
        if let Some(value) = entry.get(field) {
            view.insert(field.to_owned(), value.clone());
        }
    }
    let envelope = &entry["envelope"];
    let body = (envelope["enc"] == "none")
        .then(|| envelope.get("body"))
        .flatten();
    match body {
        Some(body) => {
            for field in ["text", "approval", "approval_response", "title", "reply_to"] {
                if let Some(value) = body.get(field) {
                    view.insert(field.to_owned(), value.clone());
                }
            }
            if let Some(code) = body["error"]["code"].as_str() {
                view.insert("error_code".into(), json!(code));
            }
        }
        None => {
            view.insert("sealed".into(), json!(true));
        }
    }
    Value::Object(view)
}

fn entries_view(page: &Value) -> Value {
    let entries = items_of(&page["entries"], "entries")
        .into_iter()
        .chain(page["entries"].as_array().into_iter().flatten().cloned())
        .collect::<Vec<_>>();
    let entries = if page["entries"].is_array() {
        page["entries"].as_array().cloned().unwrap_or_default()
    } else {
        entries
    };
    json!({
        "entries": entries.iter().map(entry_view).collect::<Vec<_>>(),
        "next_before": page.get("next_before").cloned().unwrap_or(Value::Null),
    })
}

fn replies_after(view: &Value, owner_id: &str) -> Vec<Value> {
    let mut replies = view["entries"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|entry| {
            entry["kind"] == "message"
                && entry["sender_id"] != owner_id
                && entry.get("approval").is_none()
        })
        .filter_map(|entry| {
            let text = entry["text"].as_str()?;
            Some(match entry["error_code"].as_str() {
                Some(code) => json!({"text": text, "status": "error", "error_code": code}),
                None => json!({"text": text, "status": "replied"}),
            })
        })
        .collect::<Vec<_>>();
    replies.reverse();
    replies
}

fn pending_approval(view: &Value, turn_id: &str) -> Option<Value> {
    view["entries"]
        .as_array()?
        .iter()
        .find(|entry| entry["approval"]["turn_id"] == turn_id)
        .map(|entry| entry["approval"].clone())
}

fn direct_conversation(conversations: &[Value], bot_id: &str) -> Option<String> {
    conversations
        .iter()
        .find(|conversation| {
            conversation["kind"] == "direct"
                && conversation["extra_chat"] != true
                && conversation["members"].as_array().is_some_and(|members| {
                    members
                        .iter()
                        .any(|member| member["principal_id"] == bot_id || *member == bot_id)
                })
        })
        .and_then(|conversation| conversation["id"].as_str().map(str::to_owned))
}

fn conversation_view(conversation: &Value) -> Value {
    let members = conversation["members"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|member| member["principal_id"].as_str().or_else(|| member.as_str()))
        .collect::<Vec<_>>();
    json!({
        "id": conversation["id"],
        "kind": conversation["kind"],
        "title": conversation["title"],
        "extra_chat": conversation["extra_chat"] == true,
        "members": members,
        "encryption": conversation["encryption"],
        "last_activity_at": conversation["last_activity_at"],
        "unread_count": conversation["unread_count"],
    })
}

fn plain_envelope(text: &str) -> Value {
    json!({"v": 1, "enc": "none", "body": {"text": text}})
}

fn wait_seconds(args: &Value, max: usize) -> usize {
    match args.get("wait_seconds").and_then(Value::as_u64) {
        Some(0) => 0,
        _ => limit(
            args,
            "wait_seconds",
            "waitSeconds",
            DEFAULT_WAIT_SECONDS,
            max,
        ),
    }
}

fn secret_info_only(value: Value) -> Value {
    value
}

/// `None` keeps the description, `Some(None)` clears it (null or an empty string).
fn description_change(args: &Value) -> Option<Option<String>> {
    match args.get("description")? {
        Value::Null => Some(None),
        Value::String(text) if text.trim().is_empty() => Some(None),
        Value::String(text) => Some(Some(text.clone())),
        _ => None,
    }
}

fn task_body(args: &Value, local: bool) -> Result<Value, String> {
    let mut fields = pick(args, TASK_FIELDS);
    if string(args, "instruction", "instruction").is_none() {
        return Err("create requires instruction.".into());
    }
    match fields.get("kind").and_then(Value::as_str) {
        Some("once" | "cron" | "place" | "event") => {}
        _ => return Err("create requires kind: once, cron, place or event.".into()),
    }
    if !local {
        fields.remove("enabled");
    }
    Ok(Value::Object(fields))
}

fn fire_outcome(response: Value) -> Value {
    if response["fired"] == true {
        return response;
    }
    json!({
        "fired": false,
        "note": "The task did not fire: it is disabled, paused or not due yet. Fire only runs a task that is due.",
    })
}

fn merged_discord(current: Option<&Value>, args: &Value) -> Map<String, Value> {
    let mut input = Map::new();
    if let Some(Value::Object(view)) = current {
        for field in [
            "enabled",
            "respond_to_mentions",
            "respond_to_dms",
            "channel_allow",
        ] {
            if let Some(value) = view.get(field) {
                input.insert(field.to_owned(), value.clone());
            }
        }
    }
    input.extend(pick(args, DISCORD_FIELDS));
    input
}

fn broad_approval(decision: &str, rest_of_run: bool, items: &Value) -> bool {
    decision == "always"
        || rest_of_run
        || items
            .as_array()
            .into_iter()
            .flatten()
            .any(|item| item["decision"] == "always")
}

fn is_broad_scope(scope: &str) -> bool {
    scope.trim() == "*"
}

// ---------------------------------------------------------------- bots

async fn list_bots(ctx: &Ctx) -> Result<Value, String> {
    let local = to_json(local_bots_list(local_bots(ctx)?).await.map_err(err)?)?;
    let mut bots = items_of(&local, "bots")
        .iter()
        .map(|bot| summary(bot, "this_device"))
        .collect::<Vec<_>>();
    let mut account_error = Value::Null;
    if is_signed_in(ctx).await {
        match hub(ctx, Method::GET, "bots", None).await {
            Ok(account) => bots.extend(
                items_of(&account, "bots")
                    .iter()
                    .map(|bot| summary(bot, "account")),
            ),
            Err(error) => account_error = json!(error),
        }
    }
    Ok(json!({"bots": bots, "account_error": account_error}))
}

async fn get_bot(ctx: &Ctx, id: &str) -> Result<Value, String> {
    if let Some(bot) = local_bots_get(local_bots(ctx)?, id.to_owned())
        .await
        .map_err(err)?
    {
        return Ok(placed(to_json(bot)?, "this_device"));
    }
    Ok(placed(
        hub(ctx, Method::GET, &bot_path(id, ""), None).await?,
        "account",
    ))
}

async fn create_bot(ctx: &Ctx, args: &Value) -> Result<Value, String> {
    let account = creates_on_account(string(args, "where", "where"), is_signed_in(ctx).await)?;
    let body = create_body(args)?;
    if account {
        return Ok(placed(
            hub(ctx, Method::POST, "bots", Some(&body)).await?,
            "account",
        ));
    }
    let bot = local_bots_create(local_bots(ctx)?, parse("bot", body)?)
        .await
        .map_err(err)?;
    Ok(placed(to_json(bot)?, "this_device"))
}

async fn update_bot(ctx: &Ctx, args: &Value, id: &str) -> Result<Value, String> {
    let body = update_body(args)?;
    if is_local(ctx, id).await? {
        let bot = local_bots_update(local_bots(ctx)?, id.to_owned(), parse("bot update", body)?)
            .await
            .map_err(err)?;
        return Ok(placed(to_json(bot)?, "this_device"));
    }
    let mut fields = body.as_object().cloned().unwrap_or_default();
    let wake = fields.remove("calendar_wake");
    let mut bot = if fields.is_empty() {
        get_bot(ctx, id).await?
    } else {
        hub(
            ctx,
            Method::PATCH,
            &bot_path(id, ""),
            Some(&Value::Object(fields)),
        )
        .await?
    };
    if let Some(wake) = wake {
        let saved = hub(ctx, Method::PUT, &bot_path(id, "/calendar"), Some(&wake)).await?;
        bot["calendar_wake"] = saved;
    }
    Ok(placed(bot, "account"))
}

async fn clone_bot(ctx: &Ctx, id: &str) -> Result<Value, String> {
    if is_local(ctx, id).await? {
        let bot = local_bots_clone(local_bots(ctx)?, id.to_owned())
            .await
            .map_err(err)?;
        return Ok(placed(to_json(bot)?, "this_device"));
    }
    Ok(placed(
        hub(ctx, Method::POST, &bot_path(id, "/clone"), Some(&json!({}))).await?,
        "account",
    ))
}

async fn delete_bot(ctx: &Ctx, args: &Value, id: &str) -> Result<Value, String> {
    confirm(args, id, "bot id")?;
    if is_local(ctx, id).await? {
        delete_local_bot(&ctx.app, &*local_bots(ctx)?, id, BuiltInDeletion::Refuse)
            .await
            .map_err(err)?;
    } else {
        hub(ctx, Method::DELETE, &bot_path(id, ""), None).await?;
    }
    Ok(json!({"status": "deleted", "bot_id": id}))
}

async fn bot_apps(ctx: &Ctx, args: &Value, op: &str, id: &str) -> Result<Value, String> {
    let local = is_local(ctx, id).await?;
    if op == "list_apps" {
        return if local {
            to_json(
                local_bots_apps(local_bots(ctx)?, id.to_owned())
                    .await
                    .map_err(err)?,
            )
        } else {
            hub(ctx, Method::GET, &bot_path(id, "/apps"), None).await
        };
    }
    let app_id = required(args, "target_app_id", "targetAppId")?;
    let hub_path = bot_path(id, &format!("/apps/{}", segment(&app_id)));
    match op {
        "attach_app" if local => {
            local_bots_attach_app(
                ctx.app.clone(),
                local_bots(ctx)?,
                id.to_owned(),
                app_id.clone(),
            )
            .await
            .map_err(err)?;
            Ok(json!({"status": "attached", "bot_id": id, "app_id": app_id}))
        }
        "attach_app" => {
            hub(ctx, Method::PUT, &hub_path, Some(&json!({}))).await?;
            Ok(json!({"status": "attached", "bot_id": id, "app_id": app_id}))
        }
        "detach_app" if local => {
            local_bots_detach_app(local_bots(ctx)?, id.to_owned(), app_id.clone())
                .await
                .map_err(err)?;
            Ok(json!({"status": "detached", "bot_id": id, "app_id": app_id}))
        }
        "detach_app" => {
            hub(ctx, Method::DELETE, &hub_path, None).await?;
            Ok(json!({"status": "detached", "bot_id": id, "app_id": app_id}))
        }
        _ => set_restrictions(ctx, args, id, &app_id, &hub_path, local).await,
    }
}

async fn set_restrictions(
    ctx: &Ctx,
    args: &Value,
    id: &str,
    app_id: &str,
    hub_path: &str,
    local: bool,
) -> Result<Value, String> {
    let restrictions = args
        .get("restrictions")
        .cloned()
        .ok_or("set_app_restrictions requires restrictions (an object).")?;
    if local {
        let updated = local_bots_set_app_restrictions(
            local_bots(ctx)?,
            id.to_owned(),
            app_id.to_owned(),
            parse("restrictions", restrictions)?,
        )
        .await
        .map_err(err)?;
        return to_json(updated);
    }
    hub(
        ctx,
        Method::PUT,
        &format!("{hub_path}/restrictions"),
        Some(&restrictions),
    )
    .await
}

async fn tool_grants(ctx: &Ctx, args: &Value, op: &str, id: &str) -> Result<Value, String> {
    let local = is_local(ctx, id).await?;
    if op == "list_tool_grants" {
        return if local {
            to_json(
                local_bot_tool_grants(local_bots(ctx)?, id.to_owned())
                    .await
                    .map_err(err)?,
            )
        } else {
            hub(ctx, Method::GET, &bot_path(id, "/tool-grants"), None).await
        };
    }
    let tool_name = required(args, "tool", "tool")?;
    let scope = required(args, "scope", "scope")?;
    let put = op == "set_tool_grant";
    if put && is_broad_scope(&scope) {
        confirm(
            args,
            id,
            "bot id (a '*' scope pre-approves the tool everywhere)",
        )?;
    }
    if local {
        let state = local_bots(ctx)?;
        return if put {
            to_json(
                local_bot_put_tool_grant(state, id.to_owned(), tool_name, scope)
                    .await
                    .map_err(err)?,
            )
        } else {
            Ok(json!({
                "deleted": local_bot_delete_tool_grant(state, id.to_owned(), tool_name, scope)
                    .await
                    .map_err(err)?
            }))
        };
    }
    let method = if put { Method::PUT } else { Method::DELETE };
    hub(
        ctx,
        method,
        &bot_path(id, "/tool-grants"),
        Some(&json!({"tool": tool_name, "scope": scope})),
    )
    .await
}

async fn secrets(ctx: &Ctx, args: &Value, op: &str, id: &str) -> Result<Value, String> {
    let local = is_local(ctx, id).await?;
    if op == "list_secrets" {
        return if local {
            to_json(
                local_bots_secrets(local_bots(ctx)?, id.to_owned())
                    .await
                    .map_err(err)?,
            )
        } else {
            hub(ctx, Method::GET, &bot_path(id, "/secrets"), None).await
        };
    }
    let name = required(args, "name", "name")?;
    let hub_path = bot_path(id, &format!("/secrets/{}", segment(&name)));
    if op == "delete_secret" {
        confirm(args, &name, "secret name")?;
        if local {
            local_bots_delete_secret(local_bots(ctx)?, id.to_owned(), name.clone())
                .await
                .map_err(err)?;
        } else {
            hub(ctx, Method::DELETE, &hub_path, None).await?;
        }
        return Ok(json!({"status": "deleted", "name": name}));
    }
    let value = required(args, "value", "value")?;
    let description = description_change(args);
    if local {
        let info = local_bots_set_secret(
            local_bots(ctx)?,
            id.to_owned(),
            name,
            value,
            description.map(Option::unwrap_or_default),
        )
        .await
        .map_err(err)?;
        return to_json(info).map(secret_info_only);
    }
    let mut body = json!({"value": value});
    if let Some(description) = description {
        body["description"] = json!(description);
    }
    hub(ctx, Method::PUT, &hub_path, Some(&body))
        .await
        .map(secret_info_only)
}

async fn discord(ctx: &Ctx, args: &Value, op: &str, id: &str) -> Result<Value, String> {
    let channels = managed::<std::sync::Arc<BotChannels>>(ctx, "The Discord relay")?;
    match op {
        "get_discord" => to_json(bot_discord_get(channels, id.to_owned()).await?),
        "set_discord" => {
            get_bot(ctx, id).await?;
            let current = to_json(bot_discord_get(channels.clone(), id.to_owned()).await?)?;
            let input = merged_discord(Some(&current), args);
            if !input.contains_key("enabled") {
                return Err("set_discord requires enabled (and a token the first time).".into());
            }
            to_json(
                bot_discord_set(
                    channels,
                    id.to_owned(),
                    parse("Discord settings", Value::Object(input))?,
                )
                .await?,
            )
        }
        _ => {
            confirm(args, id, "bot id")?;
            bot_discord_remove(channels, id.to_owned()).await?;
            Ok(json!({"status": "removed", "bot_id": id}))
        }
    }
}

async fn bots_tool(ctx: Ctx, args: Value) -> Result<Value, String> {
    let op = operation(&args)?;
    match op {
        "list" => list_bots(&ctx).await,
        "create" => create_bot(&ctx, &args).await,
        _ => {
            let id = bot_id(&args)?;
            match op {
                "get" => get_bot(&ctx, &id).await,
                "update" => update_bot(&ctx, &args, &id).await,
                "clone" => clone_bot(&ctx, &id).await,
                "delete" => delete_bot(&ctx, &args, &id).await,
                "list_apps" | "attach_app" | "detach_app" | "set_app_restrictions" => {
                    bot_apps(&ctx, &args, op, &id).await
                }
                "list_tool_grants" | "set_tool_grant" | "delete_tool_grant" => {
                    tool_grants(&ctx, &args, op, &id).await
                }
                "list_secrets" | "set_secret" | "delete_secret" => {
                    secrets(&ctx, &args, op, &id).await
                }
                "get_discord" | "set_discord" | "remove_discord" => {
                    discord(&ctx, &args, op, &id).await
                }
                other => Err(unknown_operation("bots", other)),
            }
        }
    }
}

// ----------------------------------------------------------- bot_tasks

async fn bot_tasks_tool(ctx: Ctx, args: Value) -> Result<Value, String> {
    let op = operation(&args)?;
    if !["list", "create", "update", "delete", "fire"].contains(&op) {
        return Err(unknown_operation("bot_tasks", op));
    }
    let id = bot_id(&args)?;
    let local = is_local(&ctx, &id).await?;
    match op {
        "list" if local => to_json(local_bot_tasks(local_bots(&ctx)?, id).await.map_err(err)?),
        "list" => hub(&ctx, Method::GET, &bot_path(&id, "/tasks"), None).await,
        "create" => {
            let body = task_body(&args, local)?;
            if local {
                to_json(
                    local_bot_create_task(local_bots(&ctx)?, id, parse("task", body)?)
                        .await
                        .map_err(err)?,
                )
            } else {
                hub(&ctx, Method::POST, &bot_path(&id, "/tasks"), Some(&body)).await
            }
        }
        _ => task_by_id(&ctx, &args, op, id, local).await,
    }
}

async fn task_by_id(
    ctx: &Ctx,
    args: &Value,
    op: &str,
    id: String,
    local: bool,
) -> Result<Value, String> {
    let task_id = required(args, "task_id", "taskId")?;
    let path = bot_path(&id, &format!("/tasks/{}", segment(&task_id)));
    match op {
        "update" => {
            let mut fields = pick(args, TASK_FIELDS);
            fields.remove("kind");
            if fields.is_empty() {
                return Err(format!(
                    "Nothing to update. Pass at least one of: {}.",
                    TASK_FIELDS[1..].join(", ")
                ));
            }
            let body = Value::Object(fields);
            if local {
                to_json(
                    local_bot_update_task(
                        local_bots(ctx)?,
                        id,
                        task_id,
                        parse("task update", body)?,
                    )
                    .await
                    .map_err(err)?,
                )
            } else {
                hub(ctx, Method::PATCH, &path, Some(&body)).await
            }
        }
        "delete" => {
            confirm(args, &task_id, "task id")?;
            if local {
                local_bot_delete_task(local_bots(ctx)?, id, task_id.clone())
                    .await
                    .map_err(err)?;
            } else {
                hub(ctx, Method::DELETE, &path, None).await?;
            }
            Ok(json!({"status": "deleted", "task_id": task_id}))
        }
        _ if local => {
            Err("fire works on account bots only; local tasks run on their own schedule.".into())
        }
        _ => hub(ctx, Method::POST, &format!("{path}/fire"), Some(&json!({})))
            .await
            .map(fire_outcome),
    }
}

// ------------------------------------------------------------ bot_chat

async fn chosen_conversation(ctx: &Ctx, id: &str, conversation_id: &str) -> Result<String, String> {
    let found = to_json(
        local_inbox_conversation(local_bots(ctx)?, conversation_id.to_owned(), None)
            .await
            .map_err(err)?,
    )?;
    let one_to_one = found["kind"] == "direct"
        && found["members"].as_array().is_some_and(|members| {
            members.len() == 2
                && members
                    .iter()
                    .any(|member| member["principal_id"] == id)
        });
    if one_to_one {
        Ok(conversation_id.to_owned())
    } else {
        Err(format!(
            "Conversation '{conversation_id}' is not a 1:1 chat with bot '{id}' on this device."
        ))
    }
}

async fn local_direct_conversation(
    ctx: &Ctx,
    id: &str,
    conversation_id: Option<&str>,
) -> Result<String, String> {
    if let Some(conversation_id) = conversation_id {
        return chosen_conversation(ctx, id, conversation_id).await;
    }
    let all = to_json(
        local_inbox_conversations(local_bots(ctx)?, None)
            .await
            .map_err(err)?,
    )?;
    if let Some(found) = direct_conversation(&items_of(&all, "conversations"), id) {
        return Ok(found);
    }
    let created = local_inbox_create(
        local_bots(ctx)?,
        parse("conversation", json!({"kind": "direct", "members": [id]}))?,
    )
    .await
    .map_err(err)?;
    Ok(to_json(created)?["id"]
        .as_str()
        .ok_or("The new conversation has no id.")?
        .to_owned())
}

async fn local_entries(
    ctx: &Ctx,
    conversation_id: &str,
    before: Option<String>,
    after: Option<String>,
    count: usize,
) -> Result<Value, String> {
    let page = local_inbox_entries(
        local_bots(ctx)?,
        conversation_id.to_owned(),
        None,
        before,
        after,
        Some(count as u64),
    )
    .await
    .map_err(err)?;
    Ok(entries_view(&to_json(page)?))
}

async fn turns_of(ctx: &Ctx) -> Result<Vec<Value>, String> {
    let host = managed::<BotHost>(ctx, "The bot host")?;
    let account = managed::<AccountHost>(ctx, "The account bot host")?;
    Ok(items_of(&to_json(bot_host_turns(host, account))?, "turns"))
}

async fn waiting_turn(
    ctx: &Ctx,
    id: &str,
    conversation_id: &str,
    message_id: &str,
) -> Option<Value> {
    turns_of(ctx).await.ok()?.into_iter().find(|turn| {
        turn["bot_id"] == id
            && turn["status"] == "waiting"
            && turn["conversation_id"] == conversation_id
            && turn["trigger_message_id"] == message_id
    })
}

async fn send_local(
    ctx: &Ctx,
    id: &str,
    text: &str,
    wait: usize,
    chosen: Option<&str>,
) -> Result<Value, String> {
    let conversation_id = local_direct_conversation(ctx, id, chosen).await?;
    let message_id = format!("mcp_{}", flow_like_types::create_id());
    let request = parse(
        "message",
        json!({"message_id": message_id, "kind": "message", "envelope": plain_envelope(text)}),
    )?;
    let sent = local_inbox_send(local_bots(ctx)?, conversation_id.clone(), request)
        .await
        .map_err(err)?;
    let cursor = to_json(sent)?["cursor"].as_str().map(str::to_owned);
    let mut result = json!({
        "where": "this_device",
        "conversation_id": conversation_id,
        "message_id": message_id,
        "status": "sent",
    });
    if wait == 0 {
        return Ok(result);
    }
    let deadline = Instant::now() + Duration::from_secs(wait as u64);
    while Instant::now() < deadline {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let view = local_entries(ctx, &conversation_id, None, cursor.clone(), 20).await?;
        if let Some(turn) = waiting_turn(ctx, id, &conversation_id, &message_id).await {
            result["status"] = json!("waiting_for_approval");
            result["approval"] = pending_approval(&view, turn["id"].as_str().unwrap_or_default())
                .unwrap_or(Value::Null);
            result["turn"] = turn;
            return Ok(result);
        }
        let replies = replies_after(&view, LOCAL_OWNER_ID);
        if !replies.is_empty() {
            let failed = replies.iter().all(|reply| reply["status"] == "error");
            result["status"] = json!(if failed { "error" } else { "replied" });
            result["replies"] = json!(replies);
            return Ok(result);
        }
    }
    result["status"] = json!("timeout");
    result["read_after_cursor"] = json!(cursor);
    result["note"] = json!(
        "The bot has not replied yet. Poll with bot_chat read (conversation_id, then entries newer than read_after_cursor, newest first) or check bot_turns list."
    );
    Ok(result)
}

async fn send_message(ctx: &Ctx, args: &Value) -> Result<Value, String> {
    let id = bot_id(args)?;
    let text = required(args, "message", "message")?;
    if is_local(ctx, &id).await? {
        let chosen = optional_string(args, "conversation_id");
        return send_local(
            ctx,
            &id,
            &text,
            wait_seconds(args, MAX_WAIT_SECONDS),
            chosen.as_deref(),
        )
        .await;
    }
    if optional_string(args, "conversation_id").is_some() {
        return Err("conversation_id picks one of several chats with a bot on this device; account bots have one.".into());
    }
    let body = json!({
        "message": text,
        "wait_seconds": wait_seconds(args, MAX_WAIT_SECONDS),
    });
    Ok(placed(
        hub(ctx, Method::POST, &bot_path(&id, "/ask"), Some(&body)).await?,
        "account",
    ))
}

async fn list_conversations(ctx: &Ctx, args: &Value) -> Result<Value, String> {
    let wanted = optional_string(args, "bot_id");
    let mut all = Vec::new();
    let local = to_json(
        local_inbox_conversations(local_bots(ctx)?, None)
            .await
            .map_err(err)?,
    )?;
    all.extend(items_of(&local, "conversations"));
    if is_signed_in(ctx).await
        && let Ok(account) = hub(ctx, Method::GET, "inbox/conversations", None).await
    {
        all.extend(items_of(&account, "conversations"));
    }
    let conversations = all
        .iter()
        .filter(|conversation| {
            wanted.as_deref().is_none_or(|bot| {
                conversation["members"].as_array().is_some_and(|members| {
                    members
                        .iter()
                        .any(|member| member["principal_id"] == bot || *member == bot)
                })
            })
        })
        .map(conversation_view)
        .collect::<Vec<_>>();
    Ok(json!({"conversations": conversations}))
}

async fn read_conversation(ctx: &Ctx, args: &Value) -> Result<Value, String> {
    let conversation_id = required(args, "conversation_id", "conversationId")?;
    let count = limit(args, "limit", "limit", 20, 50);
    let before = optional_string(args, "before");
    let after = optional_string(args, "after");
    let local = local_inbox_conversation(local_bots(ctx)?, conversation_id.clone(), None)
        .await
        .map_err(err)?
        .is_some();
    let view = if local {
        local_entries(ctx, &conversation_id, before, after, count).await?
    } else {
        let path = with_query(
            &format!("inbox/conversations/{}/entries", segment(&conversation_id)),
            &[
                ("limit", Some(count.to_string())),
                ("before", before),
                ("after", after),
            ],
        );
        entries_view(&hub(ctx, Method::GET, &path, None).await?)
    };
    let mut view = placed(view, if local { "this_device" } else { "account" });
    view["note"] = json!(
        "Entries are newest first. sealed:true entries are end-to-end encrypted and cannot be read here."
    );
    Ok(view)
}

async fn bot_chat_tool(ctx: Ctx, args: Value) -> Result<Value, String> {
    match operation(&args)? {
        "send" => send_message(&ctx, &args).await,
        "conversations" => list_conversations(&ctx, &args).await,
        "read" => read_conversation(&ctx, &args).await,
        other => Err(unknown_operation("bot_chat", other)),
    }
}

// ----------------------------------------------------------- bot_turns

async fn list_turns(ctx: &Ctx, args: &Value) -> Result<Value, String> {
    let wanted = optional_string(args, "bot_id");
    let all = boolean(args, "include_finished", "includeFinished", false);
    let mut turns = Vec::new();
    for mut turn in turns_of(ctx).await? {
        let status = turn["status"].as_str().unwrap_or_default().to_owned();
        let active = ["queued", "running", "waiting"].contains(&status.as_str());
        if (!all && !active) || wanted.as_deref().is_some_and(|bot| turn["bot_id"] != bot) {
            continue;
        }
        if status == "waiting"
            && let (Some(conversation), Some(turn_id)) = (
                turn["conversation_id"].as_str().map(str::to_owned),
                turn["id"].as_str().map(str::to_owned),
            )
            && let Ok(view) = recent_entries(ctx, &conversation).await
        {
            turn["pending_approval"] = pending_approval(&view, &turn_id).unwrap_or(Value::Null);
        }
        turns.push(turn);
    }
    Ok(json!({"turns": turns}))
}

async fn recent_entries(ctx: &Ctx, conversation_id: &str) -> Result<Value, String> {
    let local = local_inbox_conversation(local_bots(ctx)?, conversation_id.to_owned(), None)
        .await
        .map_err(err)?
        .is_some();
    if local {
        return local_entries(ctx, conversation_id, None, None, 30).await;
    }
    let path = with_query(
        &format!("inbox/conversations/{}/entries", segment(conversation_id)),
        &[("limit", Some("30".into()))],
    );
    Ok(entries_view(&hub(ctx, Method::GET, &path, None).await?))
}

async fn answer_approval(ctx: &Ctx, args: &Value) -> Result<Value, String> {
    let id = bot_id(args)?;
    let turn_id = required(args, "turn_id", "turnId")?;
    let approval_id = required(args, "approval_id", "approvalId")?;
    let decision = required(args, "decision", "decision")?;
    if !["once", "always", "deny"].contains(&decision.as_str()) {
        return Err("decision must be once, always or deny.".into());
    }
    let rest_of_run = boolean(args, "rest_of_run", "restOfRun", false);
    let items = args.get("items").cloned().unwrap_or_else(|| json!([]));
    if broad_approval(&decision, rest_of_run, &items) {
        confirm(
            args,
            &id,
            "bot id (always / rest_of_run pre-approve later calls)",
        )?;
    }
    if is_local(ctx, &id).await? {
        local_bot_answer_approval(
            ctx.app.clone(),
            id.clone(),
            turn_id.clone(),
            approval_id,
            parse("decision", json!(decision))?,
            Some(parse("items", items)?),
            Some(rest_of_run),
        )
        .await
        .map_err(|refused| format!("{}: {}", refused.code, refused.message))?;
        return Ok(json!({"status": "answered", "turn_id": turn_id}));
    }
    let body = json!({
        "approval_id": approval_id,
        "decision": decision,
        "items": items,
        "rest_of_run": rest_of_run,
    });
    hub(
        ctx,
        Method::POST,
        &bot_path(&id, &format!("/turns/{}/approval", segment(&turn_id))),
        Some(&body),
    )
    .await
}

async fn cancel_turn(ctx: &Ctx, args: &Value) -> Result<Value, String> {
    let turn_id = required(args, "turn_id", "turnId")?;
    if let Some(id) = optional_string(args, "bot_id")
        && !is_local(ctx, &id).await?
    {
        hub(
            ctx,
            Method::POST,
            &bot_path(&id, &format!("/turns/{}/cancel", segment(&turn_id))),
            Some(&json!({})),
        )
        .await?;
        return Ok(json!({"cancelled": true, "turn_id": turn_id}));
    }
    let cancelled = bot_host_cancel_turn(
        managed::<BotHost>(ctx, "The bot host")?,
        managed::<AccountHost>(ctx, "The account bot host")?,
        turn_id.clone(),
    )
    .await?;
    Ok(json!({
        "cancelled": cancelled,
        "turn_id": turn_id,
        "note": if cancelled { "" } else { "No turn with this id is hosted on this desktop (it may run elsewhere, or already finished). For an account bot pass bot_id to cancel at the hub." },
    }))
}

async fn bot_turns_tool(ctx: Ctx, args: Value) -> Result<Value, String> {
    match operation(&args)? {
        "list" => list_turns(&ctx, &args).await,
        "cancel" => cancel_turn(&ctx, &args).await,
        "answer_approval" => answer_approval(&ctx, &args).await,
        other => Err(unknown_operation("bot_turns", other)),
    }
}

// ---------------------------------------------------------- bot_memory

enum Memory {
    NoWorkspace,
    Local(String),
    Account(String),
}

async fn memory_target(ctx: &Ctx, id: &str) -> Result<Memory, String> {
    let local = local_bots_get(local_bots(ctx)?, id.to_owned()).await;
    match local {
        Ok(Some(bot)) => Ok(bot
            .workspace_app_id
            .map_or(Memory::NoWorkspace, Memory::Local)),
        Ok(None) => Ok(Memory::Account(bot_path(id, "/memory"))),
        Err(_) if is_signed_in(ctx).await => Ok(Memory::Account(bot_path(id, "/memory"))),
        Err(error) => Err(err(error)),
    }
}

fn entity_path(base: &str, args: &Value, suffix: &str) -> Result<String, String> {
    let entity_id = required(args, "entity_id", "entityId")?;
    Ok(with_query(
        &format!("{base}/entities/{}{suffix}", segment(&entity_id)),
        &[("scope", optional_string(args, "scope"))],
    ))
}

async fn memory_read(ctx: &Ctx, op: &str, args: &Value, target: Memory) -> Result<Value, String> {
    let include_superseded = boolean(args, "include_superseded", "includeSuperseded", false);
    match (op, target) {
        ("facts", Memory::NoWorkspace) => Ok(json!([])),
        (_, Memory::NoWorkspace) => Ok(json!([])),
        ("facts", Memory::Local(app_id)) => {
            to_json(bot_memory_facts(flow_state(ctx)?, app_id, Some(include_superseded)).await?)
        }
        ("facts", Memory::Account(base)) => {
            let path = with_query(
                &format!("{base}/facts"),
                &[(
                    "include_superseded",
                    include_superseded.then(|| "true".into()),
                )],
            );
            hub(ctx, Method::GET, &path, None).await
        }
        (_, Memory::Local(app_id)) => to_json(bot_memory_entities(flow_state(ctx)?, app_id).await?),
        (_, Memory::Account(base)) => {
            hub(ctx, Method::GET, &format!("{base}/entities"), None).await
        }
    }
}

async fn memory_write(
    ctx: &Ctx,
    op: &str,
    args: &Value,
    id: &str,
    target: Memory,
) -> Result<Value, String> {
    let scope = optional_string(args, "scope");
    match (op, target) {
        (_, Memory::NoWorkspace) => Ok(json!({
            "status": "nothing_to_do",
            "note": "This bot has no memory yet."
        })),
        ("forget_fact", Memory::Local(app_id)) => to_json(
            bot_memory_forget(
                flow_state(ctx)?,
                app_id,
                required(args, "fact_id", "factId")?,
            )
            .await?,
        ),
        ("forget_fact", Memory::Account(base)) => {
            let fact_id = required(args, "fact_id", "factId")?;
            hub(
                ctx,
                Method::DELETE,
                &format!("{base}/facts/{}", segment(&fact_id)),
                None,
            )
            .await
        }
        ("reset", Memory::Local(app_id)) => {
            bot_memory_reset(flow_state(ctx)?, app_id, id.to_owned()).await?;
            Ok(json!({"status": "reset", "bot_id": id}))
        }
        ("reset", Memory::Account(base)) => {
            hub(ctx, Method::DELETE, &base, None).await?;
            Ok(json!({"status": "reset", "bot_id": id}))
        }
        ("update_entity", Memory::Local(app_id)) => to_json(
            bot_memory_entity_update(
                flow_state(ctx)?,
                app_id,
                required(args, "entity_id", "entityId")?,
                scope,
                optional_string(args, "name"),
                optional_string(args, "kind"),
            )
            .await?,
        ),
        ("update_entity", Memory::Account(base)) => {
            let body = json!({"name": optional_string(args, "name"), "kind": optional_string(args, "kind")});
            let path = entity_path(&base, args, "")?;
            hub(ctx, Method::PATCH, &path, Some(&body)).await
        }
        ("merge_entities", Memory::Local(app_id)) => to_json(
            bot_memory_entity_merge(
                flow_state(ctx)?,
                app_id,
                required(args, "entity_id", "entityId")?,
                scope,
                required(args, "into", "into")?,
            )
            .await?,
        ),
        ("merge_entities", Memory::Account(base)) => {
            let body = json!({"into": required(args, "into", "into")?});
            let path = entity_path(&base, args, "/merge")?;
            hub(ctx, Method::POST, &path, Some(&body)).await
        }
        ("forget_entity", Memory::Local(app_id)) => to_json(
            bot_memory_entity_forget(
                flow_state(ctx)?,
                app_id,
                required(args, "entity_id", "entityId")?,
                scope,
            )
            .await?,
        ),
        (_, Memory::Account(base)) => {
            hub(ctx, Method::DELETE, &entity_path(&base, args, "")?, None).await
        }
        (other, _) => Err(unknown_operation("bot_memory", other)),
    }
}

async fn bot_memory_tool(ctx: Ctx, args: Value) -> Result<Value, String> {
    let op = operation(&args)?;
    if ![
        "facts",
        "forget_fact",
        "reset",
        "entities",
        "update_entity",
        "merge_entities",
        "forget_entity",
    ]
    .contains(&op)
    {
        return Err(unknown_operation("bot_memory", op));
    }
    let id = bot_id(&args)?;
    match op {
        "reset" => confirm(&args, &id, "bot id")?,
        "forget_fact" => confirm(&args, &required(&args, "fact_id", "factId")?, "fact id")?,
        "forget_entity" => confirm(
            &args,
            &required(&args, "entity_id", "entityId")?,
            "entity id",
        )?,
        "update_entity"
            if string(&args, "name", "name").is_none()
                && string(&args, "kind", "kind").is_none() =>
        {
            return Err("update_entity requires name and/or kind.".into());
        }
        _ => {}
    }
    let target = memory_target(&ctx, &id).await?;
    if MEMORY_READS.contains(&op) {
        memory_read(&ctx, op, &args, target).await
    } else {
        memory_write(&ctx, op, &args, &id, target).await
    }
}

// ------------------------------------------------------------- registry

fn str_prop(description: &str) -> Value {
    json!({"type": "string", "description": description})
}

fn bot_id_prop() -> Value {
    str_prop("Bot id from bots list.")
}

pub(super) fn tools() -> Vec<Tool> {
    vec![
        tool(
            "bots",
            Effect::ReadOps(BOT_READS),
            "Manage FlowBots: bots on this device ('this_device') and account bots ('account', when signed in). \
             Existing bots are found by id automatically. Operations: \
             list; get (bot_id); \
             create (name; optional description, instructions, appearance, model, capabilities, classification, profile_id, where='account'|'this_device', defaults to the account when signed in); \
             update (bot_id plus the fields to change; null clears a nullable field); clone (bot_id); \
             delete (bot_id, confirm=bot_id; also deletes its workspace and memory; Assistant and Flux cannot be deleted); \
             list_apps (bot_id); attach_app (bot_id, target_app_id); detach_app (bot_id, target_app_id); \
             set_app_restrictions (bot_id, target_app_id, restrictions object); \
             list_tool_grants (bot_id); set_tool_grant (bot_id, tool, scope; lets the bot run that tool without asking; scope '*' also needs confirm=bot_id); delete_tool_grant (bot_id, tool, scope); \
             list_secrets (bot_id; names only, values are never returned); set_secret (bot_id, name, value, optional description); delete_secret (bot_id, name, confirm=name); \
             get_discord (bot_id); set_discord (bot_id, enabled, token on first use, respond_to_mentions, respond_to_dms, channel_allow); remove_discord (bot_id, confirm=bot_id). \
             Bot teams, the Microsoft Teams channel, rooms and invitations are not covered here: use hub_api_search and hub_api_call.",
            operation_object(
                &[
                    "list",
                    "get",
                    "create",
                    "update",
                    "clone",
                    "delete",
                    "list_apps",
                    "attach_app",
                    "detach_app",
                    "set_app_restrictions",
                    "list_tool_grants",
                    "set_tool_grant",
                    "delete_tool_grant",
                    "list_secrets",
                    "set_secret",
                    "delete_secret",
                    "get_discord",
                    "set_discord",
                    "remove_discord",
                ],
                json!({
                    "bot_id": bot_id_prop(),
                    "where": {"type": "string", "enum": ["account", "this_device"], "description": "create only: where the new bot lives."},
                    "name": str_prop("Bot name (create/update, 1-64 characters); secret name for secret operations."),
                    "description": {"type": ["string", "null"], "description": "At most 2000 characters; for set_secret a note about the secret."},
                    "instructions": {"type": ["string", "null"], "description": "System instructions, at most 8000 characters."},
                    "appearance": {"type": "object", "description": "Avatar/appearance settings; defaults to {}."},
                    "model": {"type": "object", "description": "Model policy of the bot."},
                    "capabilities": {"type": "array", "items": {"type": "string"}},
                    "classification": str_prop("Data sensitivity class."),
                    "preset_id": str_prop("Preset to start from (create)."),
                    "profile_id": {"type": ["string", "null"]},
                    "embedding_model": {"type": ["string", "null"]},
                    "stt_model": {"type": ["string", "null"]},
                    "tts_model": {"type": ["string", "null"]},
                    "image_model": {"type": ["string", "null"]},
                    "vision_model": {"type": ["string", "null"]},
                    "subtask_model": {"type": ["string", "null"]},
                    "location": str_prop("Where the bot runs (desktop, device, server)."),
                    "execution_mode": str_prop("Execution mode; local bots accept native only."),
                    "device_id": {"type": ["string", "null"]},
                    "calendar_wake": {"type": "object"},
                    "target_app_id": str_prop("App id for app operations."),
                    "restrictions": {"type": "object", "description": "BotRestrictions for set_app_restrictions."},
                    "tool": str_prop("Tool name of a grant."),
                    "scope": str_prop("Grant scope, e.g. '*', 'host:api.example.com', 'app:<id>'."),
                    "value": str_prop("Secret value (set_secret)."),
                    "enabled": {"type": "boolean"},
                    "token": str_prop("Discord bot token (set_discord)."),
                    "respond_to_mentions": {"type": "boolean"},
                    "respond_to_dms": {"type": "boolean"},
                    "channel_allow": {"type": "array", "items": {"type": "string"}},
                    "confirm": str_prop("Repeat the bot id (or secret name) to confirm irreversible operations and scope '*' grants."),
                }),
            ),
            bots_tool,
        ),
        tool(
            "bot_tasks",
            Effect::ReadOps(TASK_READS),
            "Scheduled tasks of a bot. Operations: list (bot_id); \
             create (bot_id, instruction, kind 'once'|'cron'|'place'|'event', at for once (RFC 3339), cron + tz for cron, place/event objects; optional title, monitoring, enabled (local bots only)); \
             update (bot_id, task_id, any of at, cron, tz, instruction, title, enabled, monitoring, place, event); \
             delete (bot_id, task_id, confirm=task_id); fire (bot_id, task_id; account bots only; runs a task that is due now and returns fired:false when it is disabled or not due).",
            operation_object(
                &["list", "create", "update", "delete", "fire"],
                json!({
                    "bot_id": bot_id_prop(),
                    "task_id": str_prop("Task id from list."),
                    "kind": str_prop("once, cron, place or event (create)."),
                    "at": str_prop("RFC 3339 time of a once task."),
                    "cron": str_prop("Five-field cron expression."),
                    "tz": str_prop("IANA time zone of the cron expression; UTC when missing."),
                    "instruction": str_prop("What the bot does when the task fires."),
                    "title": str_prop("Short title."),
                    "enabled": {"type": "boolean"},
                    "monitoring": {"type": "boolean"},
                    "place": {"type": "object", "description": "latitude, longitude, radius_m, on, label, repeat, until."},
                    "event": {"type": "object"},
                    "confirm": str_prop("Repeat the task id to delete."),
                }),
            ),
            bot_tasks_tool,
        ),
        tool(
            "bot_chat",
            Effect::ReadOps(CHAT_READS),
            "Talk to a bot and read its chats. Operations: \
             send (bot_id, message, optional conversation_id of a 1:1 chat with that device bot (default: its main chat), optional wait_seconds: default 25, max 100, 0 returns at once; on timeout poll with read using the returned read_after_cursor; \
             returns the bot's replies, or status 'waiting_for_approval' with the pending approval card to answer via bot_turns answer_approval, or 'timeout'); \
             conversations (optional bot_id; lists local and account conversations; extra_chat marks a further 1:1 chat, title names it); \
             read (conversation_id, optional limit up to 50, before cursor; newest first; end-to-end encrypted entries show sealed:true and cannot be read).",
            operation_object(
                &["send", "conversations", "read"],
                json!({
                    "bot_id": bot_id_prop(),
                    "message": str_prop("Text to send (send)."),
                    "wait_seconds": {"type": "integer", "minimum": 0, "maximum": 100},
                    "conversation_id": str_prop("Conversation id from conversations or send (read, or send to a further 1:1 chat)."),
                    "limit": {"type": "integer", "minimum": 1, "maximum": 50},
                    "before": str_prop("Cursor of the oldest entry already read."),
                    "after": str_prop("Cursor: only entries newer than it (read, e.g. read_after_cursor of a timed-out send)."),
                }),
            ),
            bot_chat_tool,
        ),
        tool(
            "bot_turns",
            Effect::ReadOps(TURN_READS),
            "Running bot turns and approvals. Operations: \
             list (optional bot_id, include_finished; running, queued and waiting turns hosted on this desktop; waiting turns carry pending_approval with the card id and items); \
             cancel (turn_id; pass bot_id for account bots to cancel at the hub); \
             answer_approval (bot_id, turn_id, approval_id, decision 'once'|'always'|'deny', optional items [{args_hash, decision}] and rest_of_run; \
             'always' or rest_of_run=true pre-approve later calls and need confirm=bot_id; chats with end-to-end encryption cannot be answered here).",
            operation_object(
                &["list", "cancel", "answer_approval"],
                json!({
                    "bot_id": bot_id_prop(),
                    "turn_id": str_prop("Turn id from list."),
                    "confirm": str_prop("Repeat the bot id when answering always or rest_of_run."),
                    "approval_id": str_prop("Approval card id from pending_approval.id."),
                    "decision": {"type": "string", "enum": ["once", "always", "deny"]},
                    "items": {"type": "array", "items": object(json!({
                        "args_hash": {"type": "string"},
                        "decision": {"type": "string", "enum": ["once", "always", "deny"]},
                    }), &["args_hash", "decision"])},
                    "rest_of_run": {"type": "boolean"},
                    "include_finished": {"type": "boolean"},
                }),
            ),
            bot_turns_tool,
        ),
        tool(
            "bot_memory",
            Effect::ReadOps(MEMORY_READS),
            "A bot's long-term memory. Operations: facts (bot_id, optional include_superseded); forget_fact (bot_id, fact_id, confirm=fact_id); \
             reset (bot_id, confirm=bot_id; erases all memory); entities (bot_id); \
             update_entity (bot_id, entity_id, name and/or kind, optional scope); merge_entities (bot_id, entity_id, into, optional scope); \
             forget_entity (bot_id, entity_id, confirm=entity_id, optional scope; deletes its facts).",
            operation_object(
                &[
                    "facts",
                    "forget_fact",
                    "reset",
                    "entities",
                    "update_entity",
                    "merge_entities",
                    "forget_entity",
                ],
                json!({
                    "bot_id": bot_id_prop(),
                    "fact_id": str_prop("Fact id from facts."),
                    "entity_id": str_prop("Entity id from entities."),
                    "into": str_prop("Entity id that stays after a merge."),
                    "name": str_prop("New entity name."),
                    "kind": str_prop("person, place, organization, project or thing."),
                    "scope": str_prop("Room the entity belongs to; omit for the direct chat."),
                    "include_superseded": {"type": "boolean"},
                    "confirm": str_prop("Repeat the bot id (reset), fact id (forget_fact) or entity id (forget_entity)."),
                }),
            ),
            bot_memory_tool,
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use flow_like_local_bots::{CreateBotRequest, UpdateBotRequest};

    #[test]
    fn registers_five_operation_tools_with_read_ops() {
        let tools = tools();
        let names = tools.iter().map(|tool| tool.name).collect::<Vec<_>>();
        assert_eq!(
            names,
            ["bots", "bot_tasks", "bot_chat", "bot_turns", "bot_memory"]
        );
        for tool in &tools {
            assert_eq!(tool.schema["required"], json!(["operation"]));
        }
        let bots = &tools[0];
        assert!(
            bots.effect
                .read_only_for(&json!({"operation": "list_secrets"}))
        );
        assert!(
            !bots
                .effect
                .read_only_for(&json!({"operation": "set_secret"}))
        );
        assert!(
            !tools[3]
                .effect
                .read_only_for(&json!({"operation": "cancel"}))
        );
    }

    #[test]
    fn create_requires_a_name_and_defaults_appearance() {
        assert!(create_body(&json!({"operation": "create"})).is_err());
        let body =
            create_body(&json!({"name": "Scout", "instructions": "Help", "bot_id": "x"})).unwrap();
        assert_eq!(body["appearance"], json!({}));
        assert!(body.get("bot_id").is_none());
        let request: CreateBotRequest = parse("bot", body).unwrap();
        assert_eq!(request.name, "Scout");
    }

    #[test]
    fn update_distinguishes_null_clears_from_omitted_fields() {
        assert!(update_body(&json!({"bot_id": "b"})).is_err());
        let body = update_body(&json!({"description": null, "name": "New"})).unwrap();
        let request: UpdateBotRequest = parse("bot", body).unwrap();
        assert_eq!(request.description, Some(None));
        assert_eq!(request.name, Some(Some("New".into())));
        assert_eq!(request.instructions, None);
    }

    #[test]
    fn creation_target_follows_sign_in_and_override() {
        assert_eq!(creates_on_account(None, true), Ok(true));
        assert_eq!(creates_on_account(None, false), Ok(false));
        assert_eq!(creates_on_account(Some("this_device"), true), Ok(false));
        assert_eq!(creates_on_account(Some("account"), true), Ok(true));
        assert!(creates_on_account(Some("account"), false).is_err());
        assert!(creates_on_account(Some("cloud"), true).is_err());
    }

    #[test]
    fn replies_come_from_plain_entries_of_others_oldest_first() {
        let page = json!({"entries": [
            {"id": "3", "kind": "message", "sender_id": "bot", "envelope": {"enc": "none", "body": {"text": "second"}}},
            {"id": "2", "kind": "message", "sender_id": "bot", "envelope": {"enc": "none", "body": {"text": "first"}}},
            {"id": "1", "kind": "message", "sender_id": LOCAL_OWNER_ID, "envelope": {"enc": "none", "body": {"text": "hi"}}},
            {"id": "0", "kind": "message", "sender_id": "bot", "envelope": {"enc": "e2e"}},
        ]});
        let view = entries_view(&page);
        assert_eq!(view["entries"][3]["sealed"], json!(true));
        let replies = replies_after(&view, LOCAL_OWNER_ID);
        assert_eq!(replies[0]["text"], "first");
        assert_eq!(replies[1]["text"], "second");
    }

    #[test]
    fn approval_cards_are_found_by_turn() {
        let page = json!({"entries": [
            {"id": "a", "kind": "message", "sender_id": "bot", "envelope": {"enc": "none", "body": {"approval": {"id": "ap-1", "turn_id": "t1", "tool": "code_run"}}}},
        ]});
        let view = entries_view(&page);
        assert_eq!(pending_approval(&view, "t1").unwrap()["id"], "ap-1");
        assert!(pending_approval(&view, "t2").is_none());
    }

    #[test]
    fn direct_conversations_are_matched_by_bot_member() {
        let conversations = vec![
            json!({"id": "c1", "kind": "group", "members": [{"principal_id": "bot"}]}),
            json!({"id": "c2", "kind": "direct", "members": [{"principal_id": "me"}, {"principal_id": "bot"}]}),
        ];
        assert_eq!(
            direct_conversation(&conversations, "bot").as_deref(),
            Some("c2")
        );
        assert_eq!(direct_conversation(&conversations, "other"), None);
    }

    #[test]
    fn the_main_chat_is_preferred_over_further_chats() {
        let conversations = vec![
            json!({"id": "c1", "kind": "direct", "extra_chat": true, "members": [{"principal_id": "me"}, {"principal_id": "bot"}]}),
            json!({"id": "c2", "kind": "direct", "extra_chat": false, "members": [{"principal_id": "me"}, {"principal_id": "bot"}]}),
        ];
        assert_eq!(
            direct_conversation(&conversations, "bot").as_deref(),
            Some("c2")
        );
        assert_eq!(direct_conversation(&conversations[..1], "bot"), None);
    }

    #[test]
    fn wait_is_capped_and_zero_means_no_wait() {
        assert_eq!(wait_seconds(&json!({}), 100), 25);
        assert_eq!(wait_seconds(&json!({"wait_seconds": 0}), 100), 0);
        assert_eq!(wait_seconds(&json!({"wait_seconds": 500}), 100), 100);
    }

    #[test]
    fn approval_cards_are_not_replies_and_errors_are_flagged() {
        let page = json!({"entries": [
            {"id": "2", "kind": "message", "sender_id": "bot", "envelope": {"enc": "none", "body": {"text": "boom", "error": {"code": "BOT_TURN_TIMEOUT"}}}},
            {"id": "1", "kind": "message", "sender_id": "bot", "envelope": {"enc": "none", "body": {"text": "I need your approval: x", "approval": {"id": "ap", "turn_id": "t"}}}},
        ]});
        let replies = replies_after(&entries_view(&page), LOCAL_OWNER_ID);
        assert_eq!(replies.len(), 1);
        assert_eq!(replies[0]["status"], "error");
    }

    #[test]
    fn clearing_descriptions_and_broad_approvals_are_detected() {
        assert_eq!(description_change(&json!({})), None);
        assert_eq!(
            description_change(&json!({"description": null})),
            Some(None)
        );
        assert_eq!(description_change(&json!({"description": ""})), Some(None));
        assert_eq!(
            description_change(&json!({"description": "x"})),
            Some(Some("x".into()))
        );
        assert!(broad_approval("always", false, &json!([])));
        assert!(broad_approval("once", true, &json!([])));
        assert!(broad_approval(
            "once",
            false,
            &json!([{"decision": "always"}])
        ));
        assert!(!broad_approval("deny", false, &json!([])));
        assert!(is_broad_scope(" * "));
    }

    #[test]
    fn task_create_needs_kind_and_hub_drops_enabled() {
        assert!(task_body(&json!({"instruction": "x"}), true).is_err());
        let body = task_body(
            &json!({"instruction": "x", "kind": "cron", "enabled": false}),
            false,
        )
        .unwrap();
        assert!(body.get("enabled").is_none());
        assert_eq!(fire_outcome(json!({"fired": false}))["fired"], false);
    }

    #[test]
    fn discord_settings_merge_over_the_current_view() {
        let current = json!({"enabled": true, "respond_to_dms": false, "has_token": true});
        let merged = merged_discord(Some(&current), &json!({"respond_to_mentions": false}));
        assert_eq!(merged["enabled"], true);
        assert_eq!(merged["respond_to_dms"], false);
        assert_eq!(merged["respond_to_mentions"], false);
        assert!(!merged.contains_key("has_token"));
    }
}
