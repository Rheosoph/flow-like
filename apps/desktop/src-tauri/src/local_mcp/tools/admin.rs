use super::{
    AppTarget, Ctx, Effect, Tool, app_operation_object, boolean, confirm, err, operation,
    optional_string, required, segment, string, to_json, tool, unknown_operation,
};
use crate::state::TauriFlowLikeState;
use flow_like::app::{
    App,
    sharing::{ArchiveObserver, ExportOptions, ImportMode},
};
use reqwest::Method;
use serde_json::{Value, json};
use std::path::PathBuf;

const READS: &[&str] = &[
    "publication_status",
    "list_api_keys",
    "fork_settings",
    "list_data_sources",
    "get_data_source",
];

const OPERATIONS: &[&str] = &[
    "set_visibility",
    "request_publication",
    "publication_status",
    "list_api_keys",
    "create_api_key",
    "delete_api_key",
    "fork_settings",
    "set_fork_settings",
    "set_bot_access",
    "export",
    "import",
    "duplicate",
    "list_data_sources",
    "get_data_source",
    "create_data_source",
    "update_data_source",
    "delete_data_source",
    "check_data_source",
];

pub(super) fn app_visibility(value: &str) -> Result<&'static str, String> {
    match value.trim().to_lowercase().replace(['_', '-', ' '], "").as_str() {
        "private" => Ok("Private"),
        "prototype" => Ok("Prototype"),
        "public" => Ok("Public"),
        "publicrequestaccess" => Ok("PublicRequestAccess"),
        "offline" => Err("Apps cannot be switched to Offline; copy the app into a new offline app instead (duplicate or export/import).".into()),
        other => Err(format!(
            "Unknown visibility '{other}'. Use Private, Prototype, Public or PublicRequestAccess."
        )),
    }
}

pub(super) fn publication_target(value: &str) -> Result<&'static str, String> {
    match app_visibility(value)? {
        "Public" => Ok("PUBLIC"),
        "PublicRequestAccess" => Ok("PUBLIC_REQUEST_ACCESS"),
        _ => Err("Publication requests target Public or PublicRequestAccess.".into()),
    }
}

pub(super) fn import_mode(value: Option<&str>) -> Result<ImportMode, String> {
    match value.map(str::to_lowercase).as_deref() {
        None | Some("merge") => Ok(ImportMode::Merge),
        Some("replace") => Ok(ImportMode::Replace),
        Some(other) => Err(format!(
            "Unknown import mode '{other}'. Use merge or replace."
        )),
    }
}

fn online(target: &AppTarget, what: &str) -> Result<(), String> {
    if target.local {
        return Err(format!(
            "{what} exists only for online apps; this app is offline (local-only)."
        ));
    }
    Ok(())
}

fn path_arg(args: &Value) -> Result<PathBuf, String> {
    let path = PathBuf::from(required(args, "path", "path")?);
    if !path.is_absolute() {
        return Err(format!("path must be absolute, got '{}'.", path.display()));
    }
    Ok(path)
}

fn source_path(args: &Value) -> Result<String, String> {
    Ok(format!(
        "/data-sources/{}",
        segment(&required(args, "source_id", "sourceId")?)
    ))
}

async fn export_app(target: &AppTarget, args: &Value) -> Result<Value, String> {
    let path = path_arg(args)?;
    let state = TauriFlowLikeState::construct(&target.app())
        .await
        .map_err(err)?;
    let app = App::load(target.app_id.clone(), state)
        .await
        .map_err(|error| {
            format!(
                "App {} has no copy on this device to export: {error}",
                target.app_id
            )
        })?;
    let options = ExportOptions {
        password: optional_string(args, "password"),
        compact_tables: boolean(args, "compact", "compact", false),
    };
    let report = app
        .export_archive_with(options, path, ArchiveObserver::default())
        .await
        .map_err(|error| format!("Failed to export app {}: {error}", target.app_id))?;
    to_json(report)
}

async fn set_bot_access(target: &AppTarget, args: &Value) -> Result<Value, String> {
    let refuse = args
        .get("refuse_bots")
        .and_then(Value::as_bool)
        .ok_or("This operation requires refuse_bots (true or false).")?;
    if target.local {
        let mut app = to_json(
            crate::functions::app::get_app(target.app(), target.app_id.clone())
                .await
                .map_err(err)?,
        )?;
        app["refuse_bots"] = json!(refuse);
        let app: App = serde_json::from_value(app).map_err(err)?;
        crate::functions::app::update_app(target.app(), app)
            .await
            .map_err(err)?;
    } else {
        target
            .hub(
                Method::PATCH,
                "/settings/bots",
                Some(&json!({"refuse_bots": refuse})),
            )
            .await?;
    }
    Ok(json!({"status": "ok", "app_id": target.app_id, "refuse_bots": refuse}))
}

async fn app_admin(ctx: Ctx, args: Value) -> Result<Value, String> {
    let operation = operation(&args)?.to_owned();
    let target = AppTarget::resolve(&ctx, &args).await?;
    match operation.as_str() {
        "export" => export_app(&target, &args).await,
        "import" => {
            let mode = import_mode(string(&args, "mode", "mode"))?;
            if mode == ImportMode::Replace {
                confirm(&args, "replace", "import mode")?;
            }
            let report = crate::functions::app::sharing::import_app_from_file(
                target.app(),
                path_arg(&args)?,
                optional_string(&args, "password"),
                Some(mode),
                None,
            )
            .await
            .map_err(err)?;
            to_json(report)
        }
        "duplicate" => {
            if !target.local {
                return Err("Duplicate copies offline apps only; this app is online. Export it or fork it instead.".into());
            }
            let report = crate::functions::app::duplicate::duplicate_local_app(
                target.app(),
                target.app_id.clone(),
                optional_string(&args, "name"),
            )
            .await
            .map_err(err)?;
            to_json(report)
        }
        "set_bot_access" => set_bot_access(&target, &args).await,
        "set_visibility" => {
            if target.local {
                return Err("Offline apps cannot change visibility. To put an app online, create an online app and copy its content over (export it and import into the new app, or fork it).".into());
            }
            let visibility = app_visibility(&required(&args, "visibility", "visibility")?)?;
            if visibility == "Private" {
                confirm(&args, &target.app_id, "app id")?;
            }
            let body = json!({"visibility": visibility});
            let result = target
                .hub(Method::PATCH, "/visibility", Some(&body))
                .await?;
            Ok(
                json!({"status": "ok", "visibility": visibility, "result": result, "note": "Prototype to Public or PublicRequestAccess needs review: use request_publication."}),
            )
        }
        _ => hub_operation(&target, &operation, &args).await,
    }
}

async fn hub_operation(target: &AppTarget, operation: &str, args: &Value) -> Result<Value, String> {
    online(target, "App administration")?;
    match operation {
        "request_publication" => {
            let visibility = publication_target(&required(args, "visibility", "visibility")?)?;
            let body = json!({
                "targetVisibility": visibility,
                "message": optional_string(args, "message"),
            });
            target
                .hub(Method::POST, "/publication/request", Some(&body))
                .await
        }
        "publication_status" => target.hub(Method::GET, "/publication", None).await,
        "list_api_keys" => {
            let mut keys = target.hub(Method::GET, "/api", None).await?;
            if let Some(keys) = keys.as_array_mut() {
                for key in keys.iter_mut().filter_map(Value::as_object_mut) {
                    key.remove("creator_email");
                }
            }
            Ok(keys)
        }
        "create_api_key" => {
            let body = json!({
                "name": required(args, "name", "name")?,
                "description": optional_string(args, "description"),
                "role_id": optional_string(args, "role_id"),
                "valid_until": args.get("valid_until").cloned().unwrap_or(Value::Null),
            });
            let mut key = target.hub(Method::PUT, "/api", Some(&body)).await?;
            key["note"] =
                json!("The api_key is shown only once. Store it now; it cannot be read again.");
            Ok(key)
        }
        "delete_api_key" => {
            let id = required(args, "key_id", "keyId")?;
            confirm(args, &id, "API key id")?;
            target
                .hub(Method::DELETE, &format!("/api/{}", segment(&id)), None)
                .await?;
            Ok(json!({"status": "ok", "deleted": id}))
        }
        "fork_settings" => target.hub(Method::GET, "/settings/forking", None).await,
        "set_fork_settings" => {
            let mut body = json!({});
            for field in ["allow_forking", "fork_policy"] {
                if let Some(value) = args.get(field).filter(|value| !value.is_null()) {
                    body[field] = value.clone();
                }
            }
            if body.as_object().is_some_and(|body| body.is_empty()) {
                return Err("Pass allow_forking, fork_policy, or both.".into());
            }
            target
                .hub(Method::PATCH, "/settings/forking", Some(&body))
                .await?;
            target.hub(Method::GET, "/settings/forking", None).await
        }
        "list_data_sources" => target.hub(Method::GET, "/data-sources", None).await,
        "get_data_source" => target.hub(Method::GET, &source_path(args)?, None).await,
        "create_data_source" => {
            let source = args
                .get("source")
                .ok_or("This operation requires source (object).")?;
            target
                .hub(Method::POST, "/data-sources", Some(source))
                .await
        }
        "update_data_source" => {
            let source = args
                .get("source")
                .ok_or("This operation requires source (object).")?;
            target
                .hub(Method::PATCH, &source_path(args)?, Some(source))
                .await
        }
        "delete_data_source" => {
            let id = required(args, "source_id", "sourceId")?;
            confirm(args, &id, "data source id")?;
            target
                .hub(Method::DELETE, &source_path(args)?, None)
                .await?;
            Ok(json!({"status": "ok", "deleted": id}))
        }
        "check_data_source" => {
            target
                .hub(Method::POST, &format!("{}/check", source_path(args)?), None)
                .await
        }
        other => Err(unknown_operation("app_admin", other)),
    }
}

pub(super) fn tools() -> Vec<Tool> {
    vec![tool(
        "app_admin",
        Effect::ReadOps(READS),
        "Administer an app. Online-only operations: set_visibility {visibility: Private|Prototype|Public|PublicRequestAccess; Private drops every member but the owner, so confirm: the app id} (owner only; Prototype to Public needs review, use request_publication); request_publication {visibility: Public|PublicRequestAccess, message?}; publication_status; list_api_keys; create_api_key {name, description?, role_id?, valid_until?} (the key is returned once only); delete_api_key {key_id, confirm: the key id}; fork_settings; set_fork_settings {allow_forking?, fork_policy? {flows, files, databases, roles, widgets, templates}}; list_data_sources; get_data_source {source_id}; create_data_source {source: {name, alias, driver: postgres|mysql|clickhouse|bigquery|athena, config: the driver's connection settings without credentials, secret?: {username, password, ...}}}; update_data_source {source_id, source: any of name, alias, driver, config (replaces all settings), secret (omit to keep, {} clears)}; delete_data_source {source_id, confirm: the source id}; check_data_source {source_id} connects with the stored credentials and records the result. Any app: set_bot_access {refuse_bots} (offline apps store it locally). Local archives: export {path: absolute .flow-app file, password?, compact?} writes the app's archive (an offline app's device copy); import {path, password?, mode: merge|replace; replace needs confirm: \"replace\"} (app_id is ignored but must be a visible app); duplicate {name?} copies an offline app into a new offline app. Offline apps cannot change visibility; to go online, copy the content into a new online app. Team and roles live in `team`/`roles`/`suites`. Sales, analytics, audit, usage, inbox, sinks and locked storage are not wrapped: use hub_api_search and hub_api_call.",
        app_operation_object(
            OPERATIONS,
            json!({
                "visibility": {"type": "string"},
                "message": {"type": "string"},
                "name": {"type": "string"},
                "description": {"type": "string"},
                "role_id": {"type": "string"},
                "valid_until": {"type": "integer", "description": "Unix seconds."},
                "key_id": {"type": "string"},
                "allow_forking": {"type": "boolean"},
                "fork_policy": {"type": "object"},
                "refuse_bots": {"type": "boolean"},
                "path": {"type": "string", "description": "Absolute file path for export or import."},
                "password": {"type": "string"},
                "compact": {"type": "boolean"},
                "mode": {"type": "string", "enum": ["merge", "replace"]},
                "source_id": {"type": "string"},
                "source": {"type": "object"},
                "confirm": {"type": "string"},
            }),
        ),
        app_admin,
    )]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_visibility_uses_pascal_case_and_rejects_offline() {
        assert_eq!(
            app_visibility("public_request_access"),
            Ok("PublicRequestAccess")
        );
        assert_eq!(app_visibility("PRIVATE"), Ok("Private"));
        assert!(app_visibility("Offline").unwrap_err().contains("copy"));
        assert!(app_visibility("secret").is_err());
    }

    #[test]
    fn publication_targets_are_wire_cased_and_public_only() {
        assert_eq!(publication_target("Public"), Ok("PUBLIC"));
        assert_eq!(
            publication_target("PublicRequestAccess"),
            Ok("PUBLIC_REQUEST_ACCESS")
        );
        assert!(publication_target("Private").is_err());
    }

    #[test]
    fn import_modes_default_to_merge() {
        assert_eq!(import_mode(None), Ok(ImportMode::Merge));
        assert_eq!(import_mode(Some("Replace")), Ok(ImportMode::Replace));
        assert!(import_mode(Some("x")).is_err());
    }

    #[test]
    fn reads_are_registered_operations_and_paths_are_encoded() {
        for read in READS {
            assert!(OPERATIONS.contains(read), "{read}");
        }
        let tool = &tools()[0];
        assert!(
            tool.effect
                .read_only_for(&json!({"operation": "list_api_keys"}))
        );
        assert!(
            !tool
                .effect
                .read_only_for(&json!({"operation": "create_api_key"}))
        );
        assert_eq!(
            source_path(&json!({"source_id": "a/b"})).unwrap(),
            "/data-sources/a%2Fb"
        );
        assert!(path_arg(&json!({"path": "rel.flow-app"})).is_err());
    }
}
