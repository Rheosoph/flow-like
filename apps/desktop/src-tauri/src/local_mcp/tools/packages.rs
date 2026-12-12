use super::{
    AppTarget, Ctx, Effect, Tool, app_operation_object, boolean, confirm, err, operation,
    operation_object, optional_string, required, segment, session, signed_in_session, to_json,
    tool, unknown_operation, with_query,
};
use crate::functions::{
    app,
    developer::{self, AddProjectInput, PublishArtifactKind, RunNodeInput, ScaffoldInput},
    registry,
};
use reqwest::Method;
use serde_json::{Map, Value, json};

const PROJECT_READS: &[&str] = &[
    "list",
    "get_manifest",
    "inspect",
    "find_artifacts",
    "check_staleness",
];
const PROJECT_OPS: &[&str] = &[
    "list",
    "scaffold",
    "add",
    "remove",
    "get_manifest",
    "update_manifest",
    "inspect",
    "run_node",
    "load_into_catalog",
    "find_artifacts",
    "check_staleness",
];
const REGISTRY_READS: &[&str] = &[
    "search",
    "get",
    "versions",
    "check_publish",
    "get_meta",
    "publication_status",
    "installed",
    "check_updates",
];
const REGISTRY_OPS: &[&str] = &[
    "search",
    "get",
    "versions",
    "check_publish",
    "publish",
    "get_meta",
    "set_meta",
    "set_readme",
    "set_listed",
    "request_publication",
    "publication_status",
    "delete",
    "restore",
    "installed",
    "install",
    "uninstall",
    "update",
    "check_updates",
];
const APP_PACKAGE_READS: &[&str] = &["list", "updates"];
const APP_PACKAGE_OPS: &[&str] = &["list", "add", "update", "remove", "updates"];

/// RFC 7396 merge patch; a `null` removes the key (TOML has no null).
fn merge_patch(target: &mut Value, patch: &Value) {
    let Value::Object(patch) = patch else {
        *target = patch.clone();
        return;
    };
    if !target.is_object() {
        *target = Value::Object(Map::new());
    }
    let Some(target) = target.as_object_mut() else {
        return;
    };
    for (key, value) in patch {
        if value.is_null() {
            target.remove(key);
        } else {
            merge_patch(target.entry(key.clone()).or_insert(Value::Null), value);
        }
    }
}

/// The manifest the registry receives: the typed project manifest with the uploaded artifacts'
/// hashes and the widgets the inspection found. The node binary hash is the registry's to compute.
fn wire_manifest(
    manifest: &impl serde::Serialize,
    widgets: &[Value],
    widget_bundle_hash: Option<&str>,
    author: Option<&str>,
) -> Result<Value, String> {
    let mut wire = to_json(manifest)?;
    let object = wire
        .as_object_mut()
        .ok_or("The package manifest is not an object.")?;
    object.insert("wasm_path".into(), Value::Null);
    object.insert("wasm_hash".into(), Value::Null);
    object.insert("widgets".into(), Value::Array(widgets.to_vec()));
    object.insert("widget_bundle_hash".into(), json!(widget_bundle_hash));
    let no_authors = object
        .get("authors")
        .and_then(Value::as_array)
        .is_none_or(Vec::is_empty);
    if let (true, Some(author)) = (no_authors, author) {
        object.insert("authors".into(), json!([{ "name": author }]));
    }
    Ok(wire)
}

fn widget_entries(inspection: &Value) -> Vec<Value> {
    inspection["widgets"]
        .as_array()
        .map(|widgets| {
            widgets
                .iter()
                .map(|widget| {
                    json!({
                        "id": widget["id"],
                        "name": widget["name"],
                        "description": widget["description"],
                        "contract": widget["contract"],
                        "keywords": [],
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn search_path(args: &Value) -> String {
    let text = |key: &str| optional_string(args, key);
    let number = |key: &str| args.get(key).and_then(Value::as_u64).map(|n| n.to_string());
    let flag = |key: &str| {
        args.get(key)
            .and_then(Value::as_bool)
            .map(|value| value.to_string())
    };
    let owned = args
        .get("owned_only")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    with_query(
        "registry/search",
        &[
            ("query", text("query")),
            ("category", text("category")),
            ("author", text("author")),
            ("sort_by", text("sort_by")),
            ("sort_desc", flag("sort_desc")),
            ("offset", number("offset")),
            ("limit", number("limit")),
            ("language", text("language")),
            ("verified_only", flag("verified_only")),
            ("owned_only", owned.then(|| "true".to_owned())),
            ("include_own", (!owned).then(|| "true".to_owned())),
        ],
    )
}

fn project_path(args: &Value) -> Result<String, String> {
    required(args, "project_path", "projectPath")
}

fn package_id(args: &Value) -> Result<String, String> {
    required(args, "package_id", "packageId")
}

fn pkg_path(id: &str, suffix: &str) -> String {
    format!("registry/package/{}{suffix}", segment(id))
}

fn language(args: &Value) -> String {
    optional_string(args, "language").unwrap_or_else(|| "en".into())
}

// ---------------------------------------------------------------------------
// package_projects
// ---------------------------------------------------------------------------

async fn package_projects(ctx: Ctx, args: Value) -> Result<Value, String> {
    let app = ctx.app.clone();
    match operation(&args)? {
        "list" => to_json(developer::developer_list_projects(app).await.map_err(err)?),
        "scaffold" => {
            let input = ScaffoldInput {
                target_dir: required(&args, "target_dir", "targetDir")?,
                project_name: required(&args, "project_name", "projectName")?,
                node_language: optional_string(&args, "node_language"),
                widget_frameworks: args
                    .get("widget_frameworks")
                    .and_then(Value::as_array)
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default(),
            };
            to_json(
                developer::developer_scaffold_project(app, input)
                    .await
                    .map_err(err)?,
            )
        }
        "add" => {
            let input = AddProjectInput {
                path: required(&args, "path", "path")?,
                language: optional_string(&args, "node_language").unwrap_or_default(),
                name: required(&args, "name", "name")?,
            };
            to_json(
                developer::developer_add_project(app, input)
                    .await
                    .map_err(err)?,
            )
        }
        "remove" => {
            let id = required(&args, "project_id", "projectId")?;
            confirm(&args, &id, "project id")?;
            developer::developer_remove_project(app, id.clone())
                .await
                .map_err(err)?;
            Ok(
                json!({"status": "ok", "project_id": id, "note": "The project is unregistered; its files on disk are untouched."}),
            )
        }
        "get_manifest" => developer::developer_get_manifest(app, project_path(&args)?)
            .await
            .map_err(err),
        "update_manifest" => {
            let path = project_path(&args)?;
            let patch = args.get("patch").filter(|patch| patch.is_object()).ok_or(
                "update_manifest requires patch (a JSON merge patch object; null removes a key).",
            )?;
            let mut manifest = developer::developer_get_manifest(app.clone(), path.clone())
                .await
                .map_err(err)?;
            merge_patch(&mut manifest, patch);
            developer::developer_save_manifest(app, path, manifest.clone())
                .await
                .map_err(err)?;
            Ok(json!({"status": "ok", "manifest": manifest}))
        }
        "inspect" => to_json(
            developer::developer_inspect_package(app, project_path(&args)?)
                .await
                .map_err(err)?,
        ),
        "run_node" => {
            let inputs = args
                .get("inputs")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            let input = RunNodeInput {
                wasm_path: required(&args, "wasm_path", "wasmPath")?,
                inputs,
                node_name: optional_string(&args, "node_name").unwrap_or_default(),
            };
            to_json(
                developer::developer_run_node(app, input)
                    .await
                    .map_err(err)?,
            )
        }
        "load_into_catalog" => {
            let count = developer::developer_load_into_catalog(app, project_path(&args)?)
                .await
                .map_err(err)?;
            Ok(json!({"status": "ok", "nodes_loaded": count}))
        }
        "find_artifacts" => to_json(
            developer::developer_find_publish_artifacts(
                project_path(&args)?,
                args.get("include_wasm").and_then(Value::as_bool),
            )
            .await
            .map_err(err)?,
        ),
        "check_staleness" => {
            ensure_registry(&app).await?;
            to_json(
                developer::developer_check_staleness(app)
                    .await
                    .map_err(err)?,
            )
        }
        other => Err(unknown_operation("package_projects", other)),
    }
}

// ---------------------------------------------------------------------------
// registry
// ---------------------------------------------------------------------------

async fn check_availability(
    session: &crate::functions::ai::native_platform_tools::NativePlatformSession,
    id: &str,
    version: &str,
) -> Result<Value, String> {
    let id_check = session
        .request(Method::POST, "registry/check-id", Some(&json!({"id": id})))
        .await?;
    let version_check = session
        .request(
            Method::POST,
            "registry/check-version",
            Some(&json!({"id": id, "version": version})),
        )
        .await?;
    Ok(json!({
        "id": id,
        "version": version,
        "id_available": id_check["available"],
        "owned_by_caller": id_check["owned_by_caller"],
        "version_available": version_check["available"],
    }))
}

async fn publish(ctx: &Ctx, args: &Value) -> Result<Value, String> {
    let session = signed_in_session(ctx).await?;
    let path = project_path(args)?;
    let app = ctx.app.clone();
    let mut raw = developer::developer_get_manifest(app.clone(), path.clone())
        .await
        .map_err(err)?;
    let overrides = json!({
        "id": optional_string(args, "id"),
        "version": optional_string(args, "version"),
    });
    let mut changes = Map::new();
    for key in ["id", "version"] {
        if let Some(value) = overrides[key].as_str()
            && raw[key].as_str() != Some(value)
        {
            changes.insert(key.into(), json!(value));
        }
    }
    if !changes.is_empty() {
        merge_patch(&mut raw, &Value::Object(changes));
        developer::developer_save_manifest(app.clone(), path.clone(), raw)
            .await
            .map_err(err)?;
    }
    let manifest = developer::developer_read_manifest(path.clone())
        .await
        .map_err(err)?;
    let availability = check_availability(&session, &manifest.id, &manifest.version).await?;
    if availability["version_available"] != json!(true) {
        return Err(format!(
            "Version {} of '{}' already exists on the hub. Bump version in the manifest (update_manifest or the version argument) and publish again.",
            manifest.version, manifest.id
        ));
    }
    if availability["id_available"] != json!(true) && availability["owned_by_caller"] != json!(true)
    {
        return Err(format!(
            "The package id '{}' belongs to someone else. Choose another id.",
            manifest.id
        ));
    }
    let inspection = to_json(
        developer::developer_inspect_package(app.clone(), path.clone())
            .await
            .map_err(err)?,
    )?;
    let include_wasm = inspection["wasmPath"]
        .as_str()
        .is_some_and(|wasm| !wasm.is_empty());
    let artifacts = developer::developer_find_publish_artifacts(path.clone(), Some(include_wasm))
        .await
        .map_err(err)?;
    let targets = session
        .request(
            Method::POST,
            "registry/upload-url",
            Some(&json!({
                "id": manifest.id,
                "version": manifest.version,
                "widget_bundle": artifacts.widget_bundle.is_some(),
            })),
        )
        .await?;
    if artifacts.wasm.is_some() {
        let url = targets["upload_url"]
            .as_str()
            .ok_or("The registry returned no upload URL.")?;
        developer::developer_upload_publish_artifact(
            path.clone(),
            PublishArtifactKind::Wasm,
            url.to_owned(),
        )
        .await
        .map_err(err)?;
    }
    let mut bundle_hash = None;
    if artifacts.widget_bundle.is_some() {
        let url = targets["widget_bundle_upload_url"]
            .as_str()
            .ok_or("The registry did not provide a widget bundle upload URL.")?;
        let uploaded = developer::developer_upload_publish_artifact(
            path.clone(),
            PublishArtifactKind::WidgetBundle,
            url.to_owned(),
        )
        .await
        .map_err(err)?;
        bundle_hash = Some(uploaded.sha256);
    }
    let wire = wire_manifest(
        &manifest,
        &widget_entries(&inspection),
        bundle_hash.as_deref(),
        optional_string(args, "author").as_deref(),
    )?;
    let mut body = json!({"manifest": wire});
    if let Some(notes) = optional_string(args, "release_notes") {
        body["release_notes"] = json!(notes);
    }
    let response = session
        .request(Method::POST, "registry/publish", Some(&body))
        .await?;
    Ok(json!({
        "status": "ok",
        "package_id": response["package_id"].as_str().unwrap_or(&manifest.id),
        "version": response["version"].as_str().unwrap_or(&manifest.version),
        "message": response["message"],
        "note": "New packages publish as private. Use set_meta, set_readme, then request_publication/set_listed to list them.",
    }))
}

async fn ensure_registry(app: &tauri::AppHandle) -> Result<(), String> {
    registry::registry_get_installed_packages(app.clone())
        .await
        .map(drop)
        .map_err(err)
}

async fn token_of(ctx: &Ctx) -> Result<Option<String>, String> {
    let session = session(ctx).await?;
    if session.subject.is_none() {
        return Ok(None);
    }
    session.token().await.map(Some)
}

async fn registry_tool(ctx: Ctx, args: Value) -> Result<Value, String> {
    let operation = operation(&args)?.to_owned();
    let app = ctx.app.clone();
    match operation.as_str() {
        "search" => {
            session(&ctx)
                .await?
                .request(Method::GET, &search_path(&args), None)
                .await
        }
        "get" => {
            session(&ctx)
                .await?
                .request(Method::GET, &pkg_path(&package_id(&args)?, ""), None)
                .await
        }
        "versions" => {
            session(&ctx)
                .await?
                .request(
                    Method::GET,
                    &pkg_path(&package_id(&args)?, "/versions"),
                    None,
                )
                .await
        }
        "check_publish" => {
            let session = signed_in_session(&ctx).await?;
            check_availability(
                &session,
                &package_id(&args)?,
                &required(&args, "version", "version")?,
            )
            .await
        }
        "publish" => publish(&ctx, &args).await,
        "get_meta" => {
            let path = with_query(
                &pkg_path(&package_id(&args)?, "/meta"),
                &[("language", Some(language(&args)))],
            );
            session(&ctx).await?.request(Method::GET, &path, None).await
        }
        "set_meta" => {
            let id = package_id(&args)?;
            let lang = language(&args);
            let session = signed_in_session(&ctx).await?;
            let current = session
                .request(
                    Method::GET,
                    &with_query(&pkg_path(&id, "/meta"), &[("language", Some(lang.clone()))]),
                    None,
                )
                .await
                .unwrap_or(Value::Null);
            let mut body = json!({});
            for key in [
                "name",
                "description",
                "longDescription",
                "tags",
                "website",
                "supportUrl",
                "docsUrl",
                "useCase",
                "releaseNotes",
                "ageRating",
            ] {
                let snake = key
                    .chars()
                    .flat_map(|c| {
                        if c.is_ascii_uppercase() {
                            vec!['_', c.to_ascii_lowercase()]
                        } else {
                            vec![c]
                        }
                    })
                    .collect::<String>();
                if let Some(value) = args.get(&snake).or_else(|| args.get(key)) {
                    body[key] = value.clone();
                } else if !current[key].is_null() {
                    body[key] = current[key].clone();
                }
            }
            if body["name"].is_null() {
                return Err("set_meta requires name (the package has no metadata yet).".into());
            }
            session
                .request(
                    Method::PUT,
                    &with_query(&pkg_path(&id, "/meta"), &[("language", Some(lang))]),
                    Some(&body),
                )
                .await
        }
        "set_readme" => {
            let session = signed_in_session(&ctx).await?;
            let readme = required(&args, "readme", "readme")?;
            session
                .request(
                    Method::PUT,
                    &pkg_path(&package_id(&args)?, "/readme"),
                    Some(&json!({"readme": readme})),
                )
                .await
        }
        "set_listed" => {
            let session = signed_in_session(&ctx).await?;
            let listed = args
                .get("listed")
                .and_then(Value::as_bool)
                .ok_or("set_listed requires listed (true or false).")?;
            session
                .request(
                    Method::PATCH,
                    &pkg_path(&package_id(&args)?, "/listing"),
                    Some(&json!({"listed": listed})),
                )
                .await
        }
        "request_publication" => {
            let session = signed_in_session(&ctx).await?;
            session
                .request(
                    Method::POST,
                    &pkg_path(&package_id(&args)?, "/request-publication"),
                    Some(&json!({})),
                )
                .await
        }
        "publication_status" => {
            let session = signed_in_session(&ctx).await?;
            session
                .request(
                    Method::GET,
                    &pkg_path(&package_id(&args)?, "/publication-reviews"),
                    None,
                )
                .await
        }
        "delete" => {
            let id = package_id(&args)?;
            confirm(&args, &id, "package id")?;
            let session = signed_in_session(&ctx).await?;
            session
                .request(Method::DELETE, &pkg_path(&id, ""), None)
                .await?;
            Ok(
                json!({"status": "ok", "package_id": id, "note": "Soft deleted; restore brings it back."}),
            )
        }
        "restore" => {
            let session = signed_in_session(&ctx).await?;
            session
                .request(
                    Method::POST,
                    &pkg_path(&package_id(&args)?, "/restore"),
                    Some(&json!({})),
                )
                .await
        }
        "installed" => to_json(
            registry::registry_get_installed_packages(app)
                .await
                .map_err(err)?,
        ),
        "install" => to_json(
            registry::registry_install_package(
                app,
                package_id(&args)?,
                optional_string(&args, "version"),
                token_of(&ctx).await?,
                None,
            )
            .await
            .map_err(err)?,
        ),
        "uninstall" => {
            let id = package_id(&args)?;
            confirm(&args, &id, "package id")?;
            ensure_registry(&app).await?;
            registry::registry_uninstall_package(app, id.clone())
                .await
                .map_err(err)?;
            Ok(
                json!({"status": "ok", "package_id": id, "note": "Uninstalled device-wide; apps pinning it need it installed again."}),
            )
        }
        "update" => to_json(
            registry::registry_update_package(
                app,
                package_id(&args)?,
                optional_string(&args, "version"),
                token_of(&ctx).await?,
            )
            .await
            .map_err(err)?,
        ),
        "check_updates" => to_json(
            registry::registry_check_for_updates(app, token_of(&ctx).await?)
                .await
                .map_err(err)?,
        ),
        other => Err(unknown_operation("registry", other)),
    }
}

// ---------------------------------------------------------------------------
// app_packages
// ---------------------------------------------------------------------------

async fn pin_locally(target: &AppTarget, id: &str, version: &str) -> Result<(), String> {
    let pinned = app::app_add_package(
        target.app(),
        target.app_id.clone(),
        id.to_owned(),
        version.to_owned(),
    )
    .await;
    match pinned {
        Err(error) if target.local => Err(err(error)),
        Err(error) => {
            tracing::debug!(
                "Local MCP: package {id} pinned on the hub, local pin not mirrored: {error}"
            );
            Ok(())
        }
        Ok(()) => Ok(()),
    }
}

async fn latest_hub_version(target: &AppTarget, id: &str) -> Result<String, String> {
    let updates = target.hub(Method::GET, "/packages/updates", None).await?;
    updates
        .as_array()
        .into_iter()
        .flatten()
        .find(|update| update["packageId"] == id || update["package_id"] == id)
        .and_then(|update| {
            update["latestVersion"]
                .as_str()
                .or_else(|| update["latest_version"].as_str())
        })
        .map(str::to_owned)
        .ok_or_else(|| {
            format!("No newer version of '{id}' is available; pass version to pin a specific one.")
        })
}

async fn installed_version(target: &AppTarget, id: &str) -> Result<String, String> {
    ensure_registry(&target.app()).await?;
    registry::registry_get_installed_version(target.app(), id.to_owned())
        .await
        .map_err(err)?
        .ok_or_else(|| format!("Package '{id}' is not installed on this device."))
}

async fn app_packages(ctx: Ctx, args: Value) -> Result<Value, String> {
    let target = AppTarget::resolve(&ctx, &args).await?;
    let operation = operation(&args)?.to_owned();
    match operation.as_str() {
        "list" => {
            if target.local {
                to_json(
                    app::app_list_packages(target.app(), target.app_id.clone())
                        .await
                        .map_err(err)?,
                )
            } else {
                target.hub(Method::GET, "/packages", None).await
            }
        }
        "updates" => {
            if target.local {
                to_json(
                    registry::registry_check_for_updates(target.app(), token_of(&ctx).await?)
                        .await
                        .map_err(err)?,
                )
            } else {
                target.hub(Method::GET, "/packages/updates", None).await
            }
        }
        "add" | "update" => {
            let id = package_id(&args)?;
            let requested = optional_string(&args, "version");
            let requested = if operation == "update" && !target.local && requested.is_none() {
                Some(latest_hub_version(&target, &id).await?)
            } else {
                requested
            };
            registry::registry_install_package(
                target.app(),
                id.clone(),
                requested.clone(),
                token_of(&ctx).await?,
                None,
            )
            .await
            .map_err(err)?;
            let version = match requested {
                Some(version) => version,
                None => installed_version(&target, &id).await?,
            };
            let mut result = json!({"status": "ok", "package_id": id, "version": version});
            if !target.local {
                let auto_update = boolean(&args, "auto_update", "autoUpdate", false);
                result["hub"] = if operation == "add" {
                    target
                        .hub(
                            Method::POST,
                            "/packages",
                            Some(&json!({"packageId": id, "version": version, "autoUpdate": auto_update})),
                        )
                        .await?
                } else {
                    target
                        .hub(
                            Method::PATCH,
                            &format!("/packages/{}", segment(&id)),
                            Some(
                                &json!({"version": version, "autoUpdate": args.get("auto_update")}),
                            ),
                        )
                        .await?
                };
            }
            pin_locally(&target, &id, &version).await?;
            Ok(result)
        }
        "remove" => {
            let id = package_id(&args)?;
            confirm(&args, &id, "package id")?;
            if !target.local {
                target
                    .hub(Method::DELETE, &format!("/packages/{}", segment(&id)), None)
                    .await?;
            }
            if let Err(error) =
                app::app_remove_package(target.app(), target.app_id.clone(), id.clone()).await
            {
                if target.local {
                    return Err(err(error));
                }
                tracing::debug!(
                    "Local MCP: package {id} removed on the hub, local pin kept: {error}"
                );
            }
            Ok(json!({"status": "ok", "package_id": id}))
        }
        other => Err(unknown_operation("app_packages", other)),
    }
}

pub(super) fn tools() -> Vec<Tool> {
    vec![
        tool(
            "package_projects",
            Effect::ReadOps(PROJECT_READS),
            "Local Flow-Like package projects (WASM nodes and widgets). There is no build operation: build the project yourself with its language toolchain (cargo, npm, ...) before inspect/load_into_catalog/publish.\n\
Operations: list; scaffold {target_dir, project_name, node_language (rust|python|typescript|assemblyscript|go|cpp|csharp|kotlin|...), widget_frameworks[] (react|preact|svelte|vue|solid|lit|vanilla)} downloads the template from GitHub and registers the project; add {path, name, node_language?} registers an existing project folder; remove {project_id, confirm=project_id} only unregisters, files stay; get_manifest {project_path} returns flow-like.toml as JSON; update_manifest {project_path, patch} applies a JSON merge patch (null removes a key); inspect {project_path} lists nodes, widgets and manifest of the built package; run_node {wasm_path, inputs{}, node_name?} runs a built node; load_into_catalog {project_path} makes the built nodes usable in boards; find_artifacts {project_path, include_wasm?} shows the files publish would upload; check_staleness lists installed dev packages whose source changed.",
            operation_object(
                PROJECT_OPS,
                json!({
                    "project_path": {"type": "string"},
                    "project_id": {"type": "string"},
                    "path": {"type": "string"},
                    "name": {"type": "string"},
                    "target_dir": {"type": "string"},
                    "project_name": {"type": "string"},
                    "node_language": {"type": "string"},
                    "widget_frameworks": {"type": "array", "items": {"type": "string"}},
                    "patch": {"type": "object", "description": "JSON merge patch for the manifest."},
                    "wasm_path": {"type": "string"},
                    "node_name": {"type": "string"},
                    "inputs": {"type": "object"},
                    "include_wasm": {"type": "boolean"},
                    "confirm": {"type": "string", "description": "Repeat project_id for remove."}
                }),
            ),
            package_projects,
        ),
        tool(
            "registry",
            Effect::ReadOps(REGISTRY_READS),
            "The package registry on the hub plus this device's installed packages.\n\
Operations: search {query?, category?, author?, sort_by (relevance|name|downloads|updated_at|created_at), sort_desc?, owned_only?, limit?, offset?}; get {package_id}; versions {package_id}; check_publish {package_id, version} reports id/version availability; publish {project_path, id?, version?, release_notes?, author?} runs the whole flow (updates manifest id/version, uploads the built wasm and widget bundle, publishes; new packages are Private) and returns package_id and version; get_meta {package_id, language?}; set_meta {package_id, language?, name, description?, long_description?, tags?, website?, support_url?, docs_url?, use_case?, release_notes?, age_rating?} (unset fields keep their value); set_readme {package_id, readme}; set_listed {package_id, listed}; request_publication {package_id}; publication_status {package_id}; delete {package_id, confirm=package_id} soft deletes; restore {package_id}; installed lists packages on this device; install {package_id, version?}; uninstall {package_id, confirm=package_id} device-wide; update {package_id, version?}; check_updates.",
            operation_object(
                REGISTRY_OPS,
                json!({
                    "package_id": {"type": "string"},
                    "version": {"type": "string"},
                    "id": {"type": "string", "description": "publish: new manifest id."},
                    "project_path": {"type": "string"},
                    "release_notes": {"type": "string"},
                    "author": {"type": "string", "description": "publish: author name used when the manifest lists none."},
                    "language": {"type": "string"},
                    "query": {"type": "string"},
                    "category": {"type": "string"},
                    "sort_by": {"type": "string"},
                    "sort_desc": {"type": "boolean"},
                    "owned_only": {"type": "boolean"},
                    "verified_only": {"type": "boolean"},
                    "limit": {"type": "integer"},
                    "offset": {"type": "integer"},
                    "name": {"type": "string"},
                    "description": {"type": "string"},
                    "long_description": {"type": "string"},
                    "tags": {"type": "array", "items": {"type": "string"}},
                    "website": {"type": "string"},
                    "support_url": {"type": "string"},
                    "docs_url": {"type": "string"},
                    "use_case": {"type": "string"},
                    "age_rating": {"type": "integer"},
                    "readme": {"type": "string"},
                    "listed": {"type": "boolean"},
                    "confirm": {"type": "string", "description": "Repeat package_id for delete and uninstall."}
                }),
            ),
            registry_tool,
        ),
        tool(
            "app_packages",
            Effect::ReadOps(APP_PACKAGE_READS),
            "Packages pinned to an app. Operations: list; add {package_id, version?, auto_update?} installs the package on this device, then pins it; update {package_id, version?, auto_update?} moves the pin (latest when no version); remove {package_id, confirm=package_id}; updates lists pins with a newer version. Online apps: the package is installed locally first, then the hub pin is written and mirrored to the device; offline apps pin only on this device.",
            app_operation_object(
                APP_PACKAGE_OPS,
                json!({
                    "package_id": {"type": "string"},
                    "version": {"type": "string"},
                    "auto_update": {"type": "boolean"},
                    "confirm": {"type": "string", "description": "Repeat package_id for remove."}
                }),
            ),
            app_packages,
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_patch_sets_nests_and_removes() {
        let mut manifest =
            json!({"id": "a", "permissions": {"memory": "Low", "cache": true}, "keywords": ["x"]});
        merge_patch(
            &mut manifest,
            &json!({"permissions": {"memory": "High", "cache": null}, "version": "1.0.1", "keywords": ["y"]}),
        );
        assert_eq!(manifest["permissions"], json!({"memory": "High"}));
        assert_eq!(manifest["version"], "1.0.1");
        assert_eq!(manifest["keywords"], json!(["y"]));
    }

    #[test]
    fn wire_manifest_clears_node_hashes_and_sets_widgets() {
        let manifest = json!({"id": "p", "wasm_path": "x.wasm", "wasm_hash": "h", "authors": []});
        let widgets = vec![json!({"id": "w"})];
        let wire = wire_manifest(&manifest, &widgets, Some("abc"), Some("Ada")).unwrap();
        assert!(wire["wasm_path"].is_null() && wire["wasm_hash"].is_null());
        assert_eq!(wire["widget_bundle_hash"], "abc");
        assert_eq!(wire["widgets"], json!([{"id": "w"}]));
        assert_eq!(wire["authors"], json!([{"name": "Ada"}]));
        let kept = wire_manifest(
            &json!({"authors": [{"name": "Bo"}]}),
            &[],
            None,
            Some("Ada"),
        )
        .unwrap();
        assert_eq!(kept["authors"], json!([{"name": "Bo"}]));
    }

    #[test]
    fn widget_entries_keep_contract_and_drop_counts() {
        let inspection = json!({"widgets": [{"id": "w", "name": "W", "description": "d", "inputCount": 2, "contract": {"a": 1}}]});
        let entries = widget_entries(&inspection);
        assert_eq!(entries[0]["contract"], json!({"a": 1}));
        assert!(entries[0].get("inputCount").is_none());
    }

    #[test]
    fn search_path_encodes_and_defaults_to_include_own() {
        let path = search_path(&json!({"query": "a b", "limit": 5}));
        assert_eq!(path, "registry/search?query=a%20b&limit=5&include_own=true");
        assert!(search_path(&json!({"owned_only": true})).contains("owned_only=true"));
    }

    #[test]
    fn schemas_list_every_operation() {
        let registry = tools();
        assert_eq!(registry.len(), 3);
        for tool in registry {
            let ops = tool.schema["properties"]["operation"]["enum"]
                .as_array()
                .unwrap();
            assert!(ops.len() >= 5, "{}", tool.name);
        }
    }
}
