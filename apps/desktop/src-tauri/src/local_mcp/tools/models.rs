use super::{
    Ctx, Effect, Tool, confirm, err, limit, operation, operation_object, optional_string, required,
    segment, session, to_json, tool, ui_bridge, unknown_operation,
};
use crate::functions::{bit as bit_store, settings::profiles as store};
use flow_like::{bit::Bit, hub::BitSearchQuery};
use reqwest::Method;
use serde_json::{Map, Value, json};
use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex},
};

const OPERATIONS: &[&str] = &[
    "list_profile",
    "search",
    "get",
    "add_to_profile",
    "remove_from_profile",
    "list_custom",
    "upsert_custom",
    "remove_custom",
    "download",
    "installed",
];
const READS: &[&str] = &["list_profile", "search", "get", "list_custom", "installed"];
const SECRET_KEYS: &[&str] = &["api_key", "service_account_json", "access_token", "headers"];

enum Download {
    Running,
    Failed(String),
}

fn downloads() -> &'static Mutex<HashMap<String, Download>> {
    static DOWNLOADS: LazyLock<Mutex<HashMap<String, Download>>> = LazyLock::new(Default::default);
    &DOWNLOADS
}

fn provider_params(bit: &mut Value) -> Option<&mut Map<String, Value>> {
    bit.get_mut("parameters")?
        .get_mut("provider")?
        .get_mut("params")?
        .as_object_mut()
}

fn take_secrets(bit: &mut Value) -> Map<String, Value> {
    let mut secrets = Map::new();
    if let Some(params) = provider_params(bit) {
        for key in SECRET_KEYS {
            if let Some(value) = params.remove(*key) {
                secrets.insert((*key).into(), value);
            }
        }
    }
    secrets
}

fn put_secrets(bit: &mut Value, secrets: &Map<String, Value>) {
    if secrets.is_empty() {
        return;
    }
    let parameters = &mut bit["parameters"];
    if !parameters.is_object() {
        *parameters = json!({});
    }
    let provider = &mut parameters["provider"];
    if !provider.is_object() {
        *provider = json!({});
    }
    let params = &mut provider["params"];
    if !params.is_object() {
        *params = json!({});
    }
    if let Some(params) = params.as_object_mut() {
        params.extend(
            secrets
                .iter()
                .map(|(key, value)| (key.clone(), value.clone())),
        );
    }
}

fn strip_userinfo(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(end);
    let (_, host) = authority.rsplit_once('@')?;
    Some(format!("{scheme}://{host}{tail}"))
}

fn strip_url_credentials(value: &mut Value) {
    match value {
        Value::String(text) => {
            if let Some(clean) = strip_userinfo(text) {
                *text = clean;
            }
        }
        Value::Array(items) => items.iter_mut().for_each(strip_url_credentials),
        Value::Object(map) => map.values_mut().for_each(strip_url_credentials),
        _ => {}
    }
}

fn redacted(mut bit: Value) -> Value {
    let secrets = take_secrets(&mut bit);
    strip_url_credentials(&mut bit);
    if let Some(object) = bit.as_object_mut() {
        object.insert(
            "configured_secrets".into(),
            json!(secrets.keys().collect::<Vec<_>>()),
        );
    }
    bit
}

fn bit_value(bit: &Bit) -> Result<Value, String> {
    to_json(bit)
}

fn summary(bit: &Value) -> Value {
    let meta = &bit["meta"];
    let described = meta
        .get("en")
        .or_else(|| meta.as_object().and_then(|meta| meta.values().next()));
    let provider = &bit["parameters"]["provider"];
    json!({
        "id": bit["id"],
        "hub": bit["hub"],
        "type": bit["type"],
        "name": described.map(|meta| &meta["name"]),
        "description": described.map(|meta| &meta["description"]),
        "model_slug": bit["model_slug"],
        "provider_name": provider["provider_name"],
        "model_id": provider["model_id"],
        "context_length": bit["parameters"]["context_length"],
    })
}

fn summaries(bits: &[Bit]) -> Result<Vec<Value>, String> {
    bits.iter()
        .map(|bit| bit_value(bit).map(|value| summary(&value)))
        .collect()
}

fn split_reference<'a>(bit: &'a str, hub: Option<&'a str>) -> (&'a str, Option<&'a str>) {
    match (hub, bit.rsplit_once(':')) {
        (None, Some((hub, id))) => (id, Some(hub)),
        _ => (bit, hub),
    }
}

async fn resolve_bit(ctx: &Ctx, args: &Value) -> Result<Bit, String> {
    let reference = required(args, "bit", "bitId")?;
    let hub = optional_string(args, "hub");
    let (id, hub) = split_reference(&reference, hub.as_deref());
    if let Some(custom) = store::get_custom_bits(ctx.app.clone())
        .await
        .map_err(err)?
        .into_iter()
        .find(|bit| bit.id == id)
    {
        return Ok(custom);
    }
    bit_store::get_bit(ctx.app.clone(), id.to_owned(), hub.map(str::to_owned))
        .await
        .map_err(|error| format!("Model '{reference}' could not be loaded: {error}"))
}

fn preserved_secrets(existing: Option<&Value>, given: &Map<String, Value>) -> Map<String, Value> {
    let mut kept = existing
        .cloned()
        .map(|mut bit| take_secrets(&mut bit))
        .unwrap_or_default();
    kept.extend(
        given
            .iter()
            .map(|(key, value)| (key.clone(), value.clone())),
    );
    kept
}

fn secrets_arg(args: &Value) -> Result<Map<String, Value>, String> {
    match args.get("secrets") {
        None | Some(Value::Null) => Ok(Map::new()),
        Some(Value::Object(secrets)) => {
            if let Some(key) = secrets
                .keys()
                .find(|key| !SECRET_KEYS.contains(&key.as_str()))
            {
                return Err(format!(
                    "secrets key '{key}' is not supported; use {}.",
                    SECRET_KEYS.join(", ")
                ));
            }
            Ok(secrets.clone())
        }
        Some(other) => Err(format!("secrets must be an object, got {other}.")),
    }
}

async fn mirror_custom_bit(ctx: &Ctx, bit_id: &str, body: Option<Value>) -> Value {
    let session = match session(ctx).await {
        Ok(session) if session.subject.is_some() => session,
        Ok(_) => {
            return json!({"synced": false, "reason": "not signed in; stored on this device only"});
        }
        Err(error) => return json!({"synced": false, "error": error}),
    };
    let path = format!("user/bits/{}", segment(bit_id));
    let result = match body {
        Some(body) => session.request(Method::PUT, &path, Some(&body)).await,
        None => session.request(Method::DELETE, &path, None).await,
    };
    match result {
        Ok(_) => json!({"synced": true}),
        Err(error) => json!({"synced": false, "error": error}),
    }
}

async fn upsert_custom(ctx: &Ctx, args: &Value) -> Result<Value, String> {
    let mut bit = args
        .get("bit")
        .filter(|bit| bit.is_object())
        .cloned()
        .ok_or("upsert_custom requires bit (the model's Bit JSON object).")?;
    if bit
        .get("id")
        .and_then(Value::as_str)
        .is_none_or(str::is_empty)
    {
        bit["id"] = json!(flow_like_types::create_id());
    }
    let bit_id = bit["id"].as_str().unwrap_or_default().to_owned();
    let mut given = take_secrets(&mut bit);
    given.extend(secrets_arg(args)?);
    let existing = store::get_custom_bits(ctx.app.clone())
        .await
        .map_err(err)?
        .into_iter()
        .find(|existing| existing.id == bit_id)
        .map(|existing| bit_value(&existing))
        .transpose()?;
    let mut local = bit.clone();
    put_secrets(&mut local, &preserved_secrets(existing.as_ref(), &given));
    let local: Bit = serde_json::from_value(local)
        .map_err(|error| format!("Invalid model bit '{bit_id}': {error}"))?;
    let saved = store::upsert_custom_bit(ctx.app.clone(), local)
        .await
        .map_err(err)?;
    let mirror = mirror_custom_bit(
        ctx,
        &bit_id,
        Some(json!({"bit": bit, "secrets": (!given.is_empty()).then_some(&given)})),
    )
    .await;
    ui_bridge::profiles_changed(&ctx.app);
    Ok(json!({
        "status": "ok",
        "created": existing.is_none(),
        "bit": redacted(bit_value(&saved)?),
        "hub_mirror": mirror,
        "note": "Add the model to a profile with add_to_profile to use it there.",
    }))
}

async fn models(ctx: Ctx, args: Value) -> Result<Value, String> {
    match operation(&args)? {
        "list_profile" => {
            let bits = store::get_bits_in_current_profile(ctx.app.clone())
                .await
                .map_err(err)?;
            Ok(json!({"models": summaries(&bits)?}))
        }
        "search" => {
            let query = serde_json::from_value::<BitSearchQuery>(json!({
                "search": optional_string(&args, "query"),
                "limit": limit(&args, "limit", "limit", 20, 100),
                "offset": args.get("offset").and_then(Value::as_u64),
                "bit_types": args.get("bit_types"),
            }))
            .map_err(|error| format!("Invalid search: {error}"))?;
            let bits = bit_store::search_bits(ctx.app.clone(), query)
                .await
                .map_err(err)?;
            Ok(json!({"models": summaries(&bits)?}))
        }
        "get" => Ok(redacted(bit_value(&resolve_bit(&ctx, &args).await?)?)),
        "add_to_profile" | "remove_from_profile" => change_membership(&ctx, &args).await,
        "list_custom" => {
            let bits = store::get_custom_bits(ctx.app.clone()).await.map_err(err)?;
            let bits = bits
                .iter()
                .map(|bit| bit_value(bit).map(redacted))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(json!({"custom_models": bits}))
        }
        "upsert_custom" => upsert_custom(&ctx, &args).await,
        "remove_custom" => {
            let id = required(&args, "bit", "bitId")?;
            confirm(&args, &id, "bit id")?;
            let known = store::get_custom_bits(ctx.app.clone()).await.map_err(err)?;
            if !known.iter().any(|bit| bit.id == id) {
                return Err(format!(
                    "No custom model with id '{id}'. Use list_custom. Nothing was removed."
                ));
            }
            store::remove_custom_bit(ctx.app.clone(), id.clone())
                .await
                .map_err(err)?;
            let mirror = mirror_custom_bit(&ctx, &id, None).await;
            ui_bridge::profiles_changed(&ctx.app);
            Ok(json!({
                "status": "ok",
                "removed_bit_id": id,
                "hub_mirror": mirror,
                "note": "The model was also dropped from every profile that used it.",
            }))
        }
        "download" => download(&ctx, &args).await,
        "installed" => {
            let bit = resolve_bit(&ctx, &args).await?;
            let installed = bit_store::is_bit_installed(ctx.app.clone(), bit.clone())
                .await
                .map_err(err)?;
            let size = bit_store::get_bit_size(ctx.app.clone(), bit.clone())
                .await
                .ok();
            let download = downloads().lock().ok().and_then(|map| {
                map.get(&bit.id).map(|state| match state {
                    Download::Running => json!({"state": "running"}),
                    Download::Failed(error) => json!({"state": "failed", "error": error}),
                })
            });
            Ok(
                json!({"bit": bit.id, "installed": installed, "download_size_bytes": size, "download": download}),
            )
        }
        other => Err(unknown_operation("models", other)),
    }
}

async fn change_membership(ctx: &Ctx, args: &Value) -> Result<Value, String> {
    let adding = operation(args)? == "add_to_profile";
    let profile = super::profiles::target_profile(ctx, args).await?;
    let profile_id = profile.hub_profile.id.clone();
    let bit = match resolve_bit(ctx, args).await {
        Ok(bit) => bit,
        Err(_) if !adding => {
            let reference = required(args, "bit", "bitId")?;
            let (id, _) = split_reference(&reference, None);
            serde_json::from_value(json!({"id": id}))
                .map_err(|error| format!("Model '{reference}' could not be removed: {error}"))?
        }
        Err(error) => return Err(error),
    };
    let bit_id = bit.id.clone();
    if adding {
        store::add_bit(ctx.app.clone(), profile, bit).await
    } else {
        store::remove_bit(ctx.app.clone(), profile, bit).await
    }
    .map_err(err)?;
    ui_bridge::profiles_changed(&ctx.app);
    Ok(json!({"status": "ok", "profile_id": profile_id, "bit": bit_id, "in_profile": adding}))
}

async fn download(ctx: &Ctx, args: &Value) -> Result<Value, String> {
    let bit = resolve_bit(ctx, args).await?;
    let bit_id = bit.id.clone();
    if bit_store::is_bit_installed(ctx.app.clone(), bit.clone())
        .await
        .map_err(err)?
    {
        return Ok(json!({"status": "already_installed", "bit": bit_id}));
    }
    {
        let mut map = downloads()
            .lock()
            .map_err(|_| "Download state is unavailable.")?;
        if matches!(map.get(&bit_id), Some(Download::Running)) {
            return Ok(json!({"status": "already_downloading", "bit": bit_id}));
        }
        map.insert(bit_id.clone(), Download::Running);
    }
    let app = ctx.app.clone();
    let id = bit_id.clone();
    tauri::async_runtime::spawn(async move {
        let outcome = bit_store::download_bit(app, bit).await;
        if let Err(error) = &outcome {
            tracing::warn!("Local MCP: download of model {id} failed: {error}");
        }
        if let Ok(mut map) = downloads().lock() {
            match outcome {
                Ok(_) => map.remove(&id),
                Err(error) => map.insert(id, Download::Failed(error.to_string())),
            };
        }
    });
    Ok(json!({
        "status": "started",
        "bit": bit_id,
        "note": "The download runs in the background and shows progress in the desktop app. Poll the installed operation: it reports installed, or download state running/failed with the error.",
    }))
}

pub(super) fn tools() -> Vec<Tool> {
    vec![tool(
        "models",
        Effect::ReadOps(READS),
        "Models (bits) of the current profile and the model catalog. A model is referenced by bit (its id, or hub:id) and optional hub. Operations: list_profile (models in the current profile); search (query, optional limit, offset, bit_types such as [\"Llm\",\"Embedding\"]); get (bit); add_to_profile / remove_from_profile (bit; profile_id optional, default current profile); list_custom (the user's own model endpoints; secrets are never returned, only configured_secrets key names); upsert_custom (bit = full Bit JSON with type, meta and parameters.provider {provider_name, model_id, params{endpoint...}}; optional secrets {api_key, service_account_json, access_token, headers}; creates or updates the user-wide custom model locally and mirrors it to the hub when signed in, a failed mirror is reported in hub_mirror; omitted secrets are kept on update; then add it to a profile with add_to_profile); remove_custom (bit and confirm = the same bit id; also drops it from every profile); download (bit; starts a local model download in the background); installed (bit; whether the model files are on this device).",
        operation_object(
            OPERATIONS,
            json!({
                "bit": {"type": ["string", "object"], "description": "Model id or hub:id; for upsert_custom the full Bit JSON object."},
                "hub": {"type": "string"},
                "profile_id": {"type": "string", "description": "add_to_profile / remove_from_profile: default the current profile."},
                "query": {"type": "string"},
                "limit": {"type": "integer"},
                "offset": {"type": "integer"},
                "bit_types": {"type": "array", "items": {"type": "string"}},
                "secrets": {"type": "object", "description": "upsert_custom: api_key, service_account_json, access_token, headers."},
                "confirm": {"type": "string", "description": "remove_custom: repeat the bit id."},
            }),
        ),
        models,
    )]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn custom() -> Value {
        json!({"id": "m", "parameters": {"provider": {"provider_name": "custom:x", "params": {
            "endpoint": "https://e", "api_key": "sk-1", "headers": {"a": "b"}}}}})
    }

    #[test]
    fn secrets_are_taken_out_and_listed_by_key_only() {
        let view = redacted(custom());
        let text = view.to_string();
        assert!(!text.contains("sk-1") && !text.contains("\"headers\":{"));
        assert_eq!(view["configured_secrets"], json!(["api_key", "headers"]));
        assert_eq!(
            view["parameters"]["provider"]["params"]["endpoint"],
            "https://e"
        );
    }

    #[test]
    fn update_keeps_existing_secrets_unless_replaced() {
        let given = secrets_arg(&json!({"secrets": {"api_key": "new"}})).unwrap();
        let kept = preserved_secrets(Some(&custom()), &given);
        assert_eq!(kept["api_key"], "new");
        assert_eq!(kept["headers"], json!({"a": "b"}));
        let mut bit = json!({"id": "m"});
        put_secrets(&mut bit, &kept);
        assert_eq!(bit["parameters"]["provider"]["params"]["api_key"], "new");
    }

    #[test]
    fn unknown_secret_keys_and_non_objects_are_rejected() {
        assert!(secrets_arg(&json!({"secrets": {"password": "x"}})).is_err());
        assert!(secrets_arg(&json!({"secrets": "x"})).is_err());
        assert!(secrets_arg(&json!({})).unwrap().is_empty());
    }

    #[test]
    fn url_credentials_are_stripped_from_returned_bits() {
        let view = redacted(
            json!({"id": "m", "download_link": "https://u:p@host.example/a?x=1@2",
            "parameters": {"provider": {"params": {"endpoint": "http://k@e.example:8080/v1"}}}}),
        );
        assert_eq!(view["download_link"], "https://host.example/a?x=1@2");
        assert_eq!(
            view["parameters"]["provider"]["params"]["endpoint"],
            "http://e.example:8080/v1"
        );
        assert_eq!(strip_userinfo("https://host.example/p@q"), None);
    }

    #[test]
    fn references_split_into_hub_and_id() {
        assert_eq!(
            split_reference("https://hub.example:abc", None),
            ("abc", Some("https://hub.example"))
        );
        assert_eq!(split_reference("abc", Some("h")), ("abc", Some("h")));
        assert_eq!(split_reference("abc", None), ("abc", None));
    }

    #[test]
    fn summary_prefers_english_meta_and_omits_parameters() {
        let value = json!({"id": "m", "hub": "h", "type": "Llm",
            "meta": {"de": {"name": "D"}, "en": {"name": "E", "description": "d"}},
            "parameters": {"context_length": 8, "provider": {"provider_name": "p", "model_id": "q", "params": {"api_key": "k"}}}});
        let summary = summary(&value);
        assert_eq!(summary["name"], "E");
        assert_eq!(summary["context_length"], 8);
        assert!(!summary.to_string().contains("\"k\""));
    }

    #[test]
    fn tool_is_an_operation_tool_with_read_operations() {
        let tool = tools().remove(0);
        assert_eq!(tool.schema["required"], json!(["operation"]));
        assert!(READS.iter().all(|read| OPERATIONS.contains(read)));
        assert!(tool.effect.read_only_for(&json!({"operation": "search"})));
        assert!(
            !tool
                .effect
                .read_only_for(&json!({"operation": "remove_custom"}))
        );
        assert!(!tool.effect.read_only_for(&json!({"operation": "download"})));
    }
}
