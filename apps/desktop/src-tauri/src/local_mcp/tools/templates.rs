use super::{
    AppTarget, Ctx, Effect, Tool, app_operation_object, confirm, err, native, object, operation,
    optional_string, required, segment, session, signed_in_session, to_json, tool,
    unknown_operation, with_query,
};
use crate::functions::{app, flow::template};
use flow_like::{
    bit::Metadata,
    flow::{
        board::{Board, ExecutionStage, VersionType},
        execution::LogLevel,
    },
};
use reqwest::Method;
use serde_json::{Value, json};

const READS: &[&str] = &["list", "get", "versions", "get_meta"];
const OPS: &[&str] = &[
    "list",
    "get",
    "versions",
    "create_from_board",
    "delete",
    "get_meta",
    "set_meta",
    "create_app",
];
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

fn version_type(args: &Value) -> Result<VersionType, String> {
    match optional_string(args, "version_type")
        .map(|value| value.to_ascii_lowercase())
        .as_deref()
    {
        None | Some("patch") => Ok(VersionType::Patch),
        Some("minor") => Ok(VersionType::Minor),
        Some("major") => Ok(VersionType::Major),
        Some(other) => Err(format!(
            "Invalid version_type '{other}'. Use Major, Minor or Patch."
        )),
    }
}

fn version(args: &Value, key: &str) -> Result<Option<(u32, u32, u32)>, String> {
    super::boards::parse_version(args, key)
}

fn template_id(args: &Value) -> Result<String, String> {
    required(args, "template_id", "templateId")
}

fn template_path(app_id: &str, template_id: &str, suffix: &str) -> String {
    format!(
        "apps/{}/templates/{}{suffix}",
        segment(app_id),
        segment(template_id)
    )
}

async fn read_template(
    ctx: &Ctx,
    app_id: &str,
    template_id: &str,
    version: Option<(u32, u32, u32)>,
    local: bool,
) -> Result<Board, String> {
    if local {
        return template::get_template(
            ctx.app.clone(),
            app_id.to_owned(),
            template_id.to_owned(),
            version,
        )
        .await
        .map_err(err);
    }
    let path = with_query(
        &template_path(app_id, template_id, ""),
        &[(
            "version",
            version.map(|(major, minor, patch)| format!("{major}_{minor}_{patch}")),
        )],
    );
    let value = session(ctx)
        .await?
        .request(Method::GET, &path, None)
        .await?;
    serde_json::from_value(value).map_err(|error| format!("The template is not a board: {error}"))
}

fn merged_metadata(current: Value, args: &Value) -> Result<(Value, Metadata), String> {
    let mut meta = match current {
        Value::Object(meta) => meta,
        _ => return Err("The template's metadata could not be read as an object.".into()),
    };
    let mut changed = false;
    for field in META_FIELDS {
        if let Some(value) = args.get(*field) {
            meta.insert((*field).into(), value.clone());
            changed = true;
        }
    }
    if !changed {
        return Err(format!(
            "Nothing to update. Pass at least one of: {}.",
            META_FIELDS.join(", ")
        ));
    }
    let meta = Value::Object(meta);
    let metadata = serde_json::from_value(meta.clone())
        .map_err(|error| format!("Invalid metadata: {error}"))?;
    Ok((meta, metadata))
}

async fn create_app_from_template(ctx: &Ctx, args: &Value) -> Result<Value, String> {
    let source = AppTarget::resolve(ctx, args).await?;
    let template_id = template_id(args)?;
    let board = read_template(
        ctx,
        &source.app_id,
        &template_id,
        version(args, "version")?,
        source.local,
    )
    .await?;
    let name = optional_string(args, "name").unwrap_or_else(|| board.name.clone());
    let description =
        optional_string(args, "description").unwrap_or_else(|| board.description.clone());
    let online = args.get("online").and_then(Value::as_bool).unwrap_or(false);
    let board_id = flow_like_types::create_id();
    let (app_id, authoritative) = if online {
        let session = signed_in_session(ctx).await?;
        let created = native(
            ctx,
            "create_app",
            &json!({"name": name, "description": description, "online": true}),
        )
        .await?;
        let app_id = created["app_id"]
            .as_str()
            .ok_or("The app was created without an id.")?
            .to_owned();
        let board_path = format!("apps/{}/board/{}", segment(&app_id), segment(&board_id));
        let response = session
            .request(
                Method::PUT,
                &board_path,
                Some(&json!({
                    "name": board.name,
                    "description": board.description,
                    "log_level": board.log_level,
                    "stage": "Dev",
                    "execution_mode": board.execution_mode,
                    "template": board,
                })),
            )
            .await?;
        let instantiated = match response.get("board").filter(|board| !board.is_null()) {
            Some(board) => board.clone(),
            None => session.request(Method::GET, &board_path, None).await?,
        };
        let instantiated: Board = serde_json::from_value(instantiated)
            .map_err(|error| format!("The hub returned an unreadable board: {error}"))?;
        (app_id, Some(instantiated))
    } else {
        let metadata = Metadata {
            name: name.clone(),
            description: description.clone(),
            use_case: Some(String::new()),
            ..Default::default()
        };
        let created = app::create_app(ctx.app.clone(), None, metadata, vec![], None)
            .await
            .map_err(err)?;
        (created.id, None)
    };
    let authoritative_updated_at = authoritative.as_ref().map(|board| board.updated_at);
    let template_board = authoritative.is_none().then(|| board.clone());
    app::upsert_board(
        ctx.app.clone(),
        app_id.clone(),
        Some(board_id.clone()),
        board.name.clone(),
        board.description.clone(),
        Some(board.log_level).or(Some(LogLevel::Debug)),
        Some(ExecutionStage::Dev),
        Some(board.execution_mode.clone()),
        authoritative,
        template_board,
        authoritative_updated_at,
    )
    .await
    .map_err(err)?;
    Ok(json!({
        "status": "ok",
        "app_id": app_id,
        "board_id": board_id,
        "offline": !online,
        "note": if online { "The app also has a blank 'Initial Board'; delete it if unwanted." } else { "Offline app created from the template." },
    }))
}

async fn templates(ctx: Ctx, args: Value) -> Result<Value, String> {
    let operation = operation(&args)?.to_owned();
    if operation == "create_app" {
        return create_app_from_template(&ctx, &args).await;
    }
    let target = AppTarget::resolve(&ctx, &args).await?;
    let lang = language(&args);
    match operation.as_str() {
        "list" => {
            if target.local {
                to_json(
                    template::get_templates(
                        target.app(),
                        Some(target.app_id.clone()),
                        Some(lang),
                        Some(true),
                        None,
                    )
                    .await
                    .map_err(err)?,
                )
            } else {
                target
                    .hub(
                        Method::GET,
                        &with_query("/templates", &[("language", Some(lang))]),
                        None,
                    )
                    .await
            }
        }
        "get" => to_json(
            read_template(
                &ctx,
                &target.app_id,
                &template_id(&args)?,
                version(&args, "version")?,
                target.local,
            )
            .await?,
        ),
        "versions" => {
            let id = template_id(&args)?;
            if target.local {
                to_json(
                    template::get_template_versions(target.app(), target.app_id.clone(), id)
                        .await
                        .map_err(err)?,
                )
            } else {
                let board = read_template(&ctx, &target.app_id, &id, None, false).await?;
                Ok(
                    json!({"latest": board.version, "note": "The hub lists only the latest version."}),
                )
            }
        }
        "create_from_board" => {
            let board_id = required(&args, "board_id", "boardId")?;
            let existing = optional_string(&args, "template_id");
            let board_version = version(&args, "board_version")?;
            let version_type = version_type(&args)?;
            let (id, version) = if target.local {
                template::upsert_template(
                    target.app(),
                    target.app_id.clone(),
                    board_id,
                    existing,
                    board_version,
                    Some(version_type),
                )
                .await
                .map_err(err)?
            } else {
                let response = target
                    .hub(
                        Method::PUT,
                        &format!(
                            "/templates/{}",
                            segment(existing.as_deref().unwrap_or("new"))
                        ),
                        Some(&json!({
                            "board_id": board_id,
                            "board_version": board_version,
                            "version_type": version_type,
                        })),
                    )
                    .await?;
                let (id, version): (String, (u32, u32, u32)) = serde_json::from_value(response)
                    .map_err(|error| format!("Unexpected hub answer: {error}"))?;
                if let Err(error) = template::upsert_template(
                    target.app(),
                    target.app_id.clone(),
                    board_id_of(&args)?,
                    Some(id.clone()),
                    board_version,
                    Some(version_type),
                )
                .await
                {
                    tracing::debug!(
                        "Local MCP: template {id} created on the hub, local mirror failed: {error}"
                    );
                }
                (id, version)
            };
            Ok(json!({"status": "ok", "template_id": id, "version": version}))
        }
        "delete" => {
            let id = template_id(&args)?;
            confirm(&args, &id, "template id")?;
            if !target.local {
                target
                    .hub(
                        Method::DELETE,
                        &format!("/templates/{}", segment(&id)),
                        None,
                    )
                    .await?;
            }
            match template::delete_template(target.app(), target.app_id.clone(), id.clone()).await {
                Err(error) if target.local => return Err(err(error)),
                Err(error) => tracing::debug!(
                    "Local MCP: template {id} deleted on the hub, local copy kept: {error}"
                ),
                Ok(()) => {}
            }
            Ok(json!({"status": "ok", "template_id": id}))
        }
        "get_meta" => get_meta(&target, &template_id(&args)?, &lang).await,
        "set_meta" => {
            let id = template_id(&args)?;
            let (meta, metadata) = merged_metadata(get_meta(&target, &id, &lang).await?, &args)?;
            if !target.local {
                target
                    .hub(
                        Method::PUT,
                        &with_query(
                            "/meta",
                            &[
                                ("language", Some(lang.clone())),
                                ("template_id", Some(id.clone())),
                            ],
                        ),
                        Some(&meta),
                    )
                    .await?;
            }
            let pushed = template::push_template_meta(
                target.app(),
                target.app_id.clone(),
                id.clone(),
                metadata,
                Some(lang),
            )
            .await;
            match pushed {
                Err(error) if target.local => return Err(err(error)),
                Err(error) => tracing::debug!(
                    "Local MCP: template {id} meta saved on the hub, local mirror failed: {error}"
                ),
                Ok(()) => {}
            }
            Ok(json!({"status": "ok", "template_id": id, "meta": meta}))
        }
        other => Err(unknown_operation("templates", other)),
    }
}

fn board_id_of(args: &Value) -> Result<String, String> {
    required(args, "board_id", "boardId")
}

async fn get_meta(target: &AppTarget, template_id: &str, language: &str) -> Result<Value, String> {
    if target.local {
        to_json(
            template::get_template_meta(
                target.app(),
                target.app_id.clone(),
                template_id.to_owned(),
                Some(language.to_owned()),
            )
            .await
            .map_err(err)?,
        )
    } else {
        target
            .hub(
                Method::GET,
                &with_query(
                    "/meta",
                    &[
                        ("language", Some(language.to_owned())),
                        ("template_id", Some(template_id.to_owned())),
                    ],
                ),
                None,
            )
            .await
    }
}

pub(super) fn tools() -> Vec<Tool> {
    vec![
        tool(
            "search_templates",
            Effect::Read,
            "Search app templates on the hub and your own apps. Returns metadata only; use templates get/create_app with a hit's app_id and template_id.",
            object(
                json!({"query": {"type": "string"}, "category": {"type": "string"}, "tag": {"type": "string"}, "forkable_only": {"type": "boolean"}, "limit": {"type": "integer"}, "public_offset": {"type": "integer"}, "owned_offset": {"type": "integer"}}),
                &["query"],
            ),
            |ctx, args| async move { native(&ctx, "search_templates", &args).await },
        ),
        tool(
            "templates",
            Effect::ReadOps(READS),
            "App templates (a board saved as a reusable starting point). All operations take app_id: list {app_id, language?}; get {app_id, template_id, version?} returns the template board; versions {app_id, template_id}; create_from_board {app_id, board_id, template_id? (new version of an existing template), board_version?, version_type? (Major|Minor|Patch, default Patch)}; delete {app_id, template_id, confirm=template_id}; get_meta {app_id, template_id, language?}; set_meta {app_id, template_id, language?, name?, description?, long_description?, tags?, use_case?, ...} (unset fields keep their value). create_app {app_id (the template's app), template_id, version?, name?, description?, online? default false} makes a new app whose board is the template and returns app_id and board_id.",
            app_operation_object(
                OPS,
                json!({
                        "app_id": {"type": "string", "description": "App id from list_apps (the template's app for create_app)."},
                        "template_id": {"type": "string"},
                        "board_id": {"type": "string"},
                        "board_version": {"description": "[major, minor, patch] or \"1.0.3\"."},
                        "version": {"description": "[major, minor, patch] or \"1.0.3\"."},
                        "version_type": {"type": "string", "enum": ["Major", "Minor", "Patch"]},
                        "language": {"type": "string"},
                        "query": {"type": "string"},
                        "category": {"type": "string"},
                        "tag": {"type": "string"},
                        "forkable_only": {"type": "boolean"},
                        "limit": {"type": "integer"},
                        "online": {"type": "boolean"},
                        "name": {"type": "string"},
                        "description": {"type": "string"},
                        "long_description": {"type": "string"},
                        "release_notes": {"type": "string"},
                        "tags": {"type": "array", "items": {"type": "string"}},
                        "use_case": {"type": "string"},
                        "website": {"type": "string"},
                        "support_url": {"type": "string"},
                        "docs_url": {"type": "string"},
                        "confirm": {"type": "string", "description": "Repeat template_id for delete."}
                }),
            ),
            templates,
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_type_defaults_to_patch_and_rejects_unknown() {
        assert!(matches!(version_type(&json!({})), Ok(VersionType::Patch)));
        assert!(matches!(
            version_type(&json!({"version_type": "Major"})),
            Ok(VersionType::Major)
        ));
        assert!(version_type(&json!({"version_type": "huge"})).is_err());
    }

    #[test]
    fn metadata_merge_keeps_unset_fields_and_requires_a_change() {
        let mut current = serde_json::to_value(Metadata::default()).unwrap();
        current["name"] = json!("T");
        let (meta, _) = merged_metadata(current.clone(), &json!({"description": "new"})).unwrap();
        assert_eq!(meta["name"], "T");
        assert_eq!(meta["description"], "new");
        assert!(merged_metadata(current, &json!({})).is_err());
    }

    #[test]
    fn schema_requires_only_operation() {
        let tools = tools();
        assert_eq!(tools[1].schema["required"], json!(["operation", "app_id"]));
        assert!(template_path("a/b", "t", "").contains("a%2Fb"));
    }
}
