use super::{
    AppTarget, Ctx, Effect, Tool, app_object, err, native, object, optional_string, required,
    string, to_json, tool,
};
use crate::functions::app;
use flow_like::bit::Metadata;
use reqwest::Method;
use serde_json::{Map, Value, json};

const META_FIELDS: &[&str] = &[
    "name",
    "description",
    "long_description",
    "release_notes",
    "tags",
    "use_case",
    "website",
    "support_url",
    "docs_url",
];

fn language(args: &Value) -> String {
    optional_string(args, "language").unwrap_or_else(|| "en".into())
}

async fn list_apps(ctx: Ctx, args: Value) -> Result<Value, String> {
    native(&ctx, "list_apps", &args).await
}

async fn inspect_app(ctx: Ctx, args: Value) -> Result<Value, String> {
    native(&ctx, "inspect_app", &args).await
}

async fn create_app(ctx: Ctx, mut args: Value) -> Result<Value, String> {
    if args.get("online").is_none() {
        args["online"] = json!(false);
    }
    native(&ctx, "create_app", &args).await
}

async fn read_meta(target: &AppTarget, language: &str) -> Result<Value, String> {
    if target.local {
        to_json(
            app::get_app_meta(target.app(), target.app_id.clone(), Some(language.into()))
                .await
                .map_err(err)?,
        )
    } else {
        target
            .hub(Method::GET, &format!("/meta?language={language}"), None)
            .await
    }
}

async fn get_app(ctx: Ctx, args: Value) -> Result<Value, String> {
    let target = AppTarget::resolve(&ctx, &args).await?;
    let app = if target.local {
        to_json(
            app::get_app(target.app(), target.app_id.clone())
                .await
                .map_err(err)?,
        )?
    } else {
        target.hub(Method::GET, "", None).await?
    };
    let meta = read_meta(&target, &language(&args)).await?;
    Ok(json!({
        "app_id": target.app_id,
        "offline": target.local,
        "app": app,
        "meta": meta,
    }))
}

async fn update_app_meta(ctx: Ctx, args: Value) -> Result<Value, String> {
    let target = AppTarget::resolve(&ctx, &args).await?;
    let language = language(&args);
    let mut meta = match read_meta(&target, &language).await? {
        Value::Object(meta) => meta,
        _ => return Err("The app's metadata could not be read as an object.".into()),
    };
    let mut changed = Map::new();
    for field in META_FIELDS {
        if let Some(value) = args.get(*field) {
            meta.insert((*field).into(), value.clone());
            changed.insert((*field).into(), value.clone());
        }
    }
    if changed.is_empty() {
        return Err(format!(
            "Nothing to update. Pass at least one of: {}.",
            META_FIELDS.join(", ")
        ));
    }
    let meta = Value::Object(meta);
    let metadata: Metadata = serde_json::from_value(meta.clone())
        .map_err(|error| format!("Invalid metadata: {error}"))?;
    if !target.local {
        target
            .hub(
                Method::PUT,
                &format!("/meta?language={language}"),
                Some(&meta),
            )
            .await?;
    }
    app::push_app_meta(
        target.app(),
        target.app_id.clone(),
        metadata,
        Some(language.clone()),
        None,
    )
    .await
    .map_err(err)?;
    Ok(json!({"status": "ok", "app_id": target.app_id, "language": language, "updated": changed}))
}

async fn delete_app(ctx: Ctx, args: Value) -> Result<Value, String> {
    let target = AppTarget::resolve(&ctx, &args).await?;
    let confirm = required(&args, "confirm_name", "confirmName")?;
    let name = read_meta(&target, "en").await?["name"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    if confirm.trim() != name.trim() {
        return Err(format!(
            "confirm_name must equal the app's name exactly ('{name}'). Nothing was deleted."
        ));
    }
    if target.local {
        app::delete_app(target.app(), target.app_id.clone())
            .await
            .map_err(err)?;
    } else {
        target.hub(Method::DELETE, "", None).await?;
        if let Err(error) = app::delete_app(target.app(), target.app_id.clone()).await {
            tracing::debug!(
                "Local MCP: app {} deleted on the hub, local copy not removed: {error}",
                target.app_id
            );
        }
    }
    Ok(json!({"status": "ok", "deleted_app_id": target.app_id, "offline": target.local}))
}

async fn get_stylesheet(ctx: Ctx, args: Value) -> Result<Value, String> {
    let target = AppTarget::resolve(&ctx, &args).await?;
    let css = if target.local {
        app::app_get_stylesheet(target.app(), target.app_id.clone())
            .await
            .map_err(err)?
    } else {
        target
            .hub(Method::GET, "/settings/appearance", None)
            .await?
            .get("custom_css")
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    Ok(json!({"app_id": target.app_id, "css": css.unwrap_or_default()}))
}

async fn set_stylesheet(ctx: Ctx, args: Value) -> Result<Value, String> {
    let target = AppTarget::resolve(&ctx, &args).await?;
    let css = string(&args, "css", "css").unwrap_or_default().to_owned();
    if target.local {
        app::app_set_stylesheet(target.app(), target.app_id.clone(), css)
            .await
            .map_err(err)?;
    } else {
        target
            .hub(
                Method::PATCH,
                "/settings/appearance",
                Some(&json!({"custom_css": css})),
            )
            .await?;
    }
    Ok(json!({"status": "ok", "app_id": target.app_id}))
}

pub(super) fn tools() -> Vec<Tool> {
    vec![
        tool(
            "list_apps",
            Effect::Read,
            "List the apps of the current profile with id, name, description and whether each is offline (device only) or online (hub).",
            object(
                json!({"query": {"type": "string", "description": "Optional filter on id, name or description."}}),
                &[],
            ),
            list_apps,
        ),
        tool(
            "inspect_app",
            Effect::Read,
            "Overview of one app: boards (with node types), events, tables, ontology overlays, widgets and board variables.",
            app_object(
                json!({"sections": {"type": "array", "items": {"type": "string", "enum": ["boards", "events", "tables", "overlays", "widgets", "variables"]}, "description": "Subset to read; all when omitted."}}),
                &[],
            ),
            inspect_app,
        ),
        tool(
            "get_app",
            Effect::Read,
            "Read an app record and its metadata (name, description, tags, …).",
            app_object(
                json!({"language": {"type": "string", "description": "Metadata language, default en."}}),
                &[],
            ),
            get_app,
        ),
        tool(
            "create_app",
            Effect::Write,
            "Create an app with an initial board and add it to the current profile. Offline by default (lives only on this device); online=true creates it on the hub and needs a signed-in account.",
            object(
                json!({
                    "name": {"type": "string"},
                    "description": {"type": "string"},
                    "online": {"type": "boolean", "description": "Create on the hub instead of this device. Default false."},
                }),
                &["name"],
            ),
            create_app,
        ),
        tool(
            "update_app_meta",
            Effect::Write,
            "Change an app's metadata. Only the fields passed change.",
            app_object(
                json!({
                    "language": {"type": "string", "description": "Metadata language, default en."},
                    "name": {"type": "string"},
                    "description": {"type": "string"},
                    "long_description": {"type": "string"},
                    "release_notes": {"type": "string"},
                    "tags": {"type": "array", "items": {"type": "string"}},
                    "use_case": {"type": "string"},
                    "website": {"type": "string"},
                    "support_url": {"type": "string"},
                    "docs_url": {"type": "string"},
                }),
                &[],
            ),
            update_app_meta,
        ),
        tool(
            "delete_app",
            Effect::Destructive,
            "Delete an app and all of its boards, data and files. Online apps are deleted on the hub for every member. Irreversible.",
            app_object(
                json!({"confirm_name": {"type": "string", "description": "The app's exact name, as a safeguard."}}),
                &["confirm_name"],
            ),
            delete_app,
        ),
        tool(
            "get_app_stylesheet",
            Effect::Read,
            "Read the app-wide custom CSS applied to all of its pages.",
            app_object(json!({}), &[]),
            get_stylesheet,
        ),
        tool(
            "set_app_stylesheet",
            Effect::Write,
            "Replace the app-wide custom CSS applied to all of its pages. An empty string removes it.",
            app_object(json!({"css": {"type": "string"}}), &["css"]),
            set_stylesheet,
        ),
    ]
}
