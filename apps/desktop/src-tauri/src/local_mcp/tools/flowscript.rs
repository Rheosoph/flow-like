use super::{
    AppTarget, Ctx, Effect, Tool, app_object, boards::parse_version, boolean, err, object,
    optional_string, required, segment, to_json, tool,
};
use crate::functions::flow::board;
use reqwest::Method;
use serde_json::{Map, Value, json};

const BULKY_RESULT_KEYS: &[&str] = &["commands", "board_commands"];

fn string_list(args: &Value, key: &str) -> Result<Option<Vec<String>>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| item.as_str().map(str::to_owned))
            .collect::<Option<Vec<_>>>()
            .map(Some)
            .ok_or_else(|| format!("{key} must be an array of strings.")),
        Some(_) => Err(format!("{key} must be an array of strings.")),
    }
}

fn flowscript_source(args: &Value) -> Result<String, String> {
    args.get("flowscript")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| "This operation requires flowscript.".into())
}

fn scoped(flowscript: String, scope_anchors: Option<Vec<String>>, board_id: &str) -> Value {
    let mut result = json!({"board_id": board_id, "flowscript": flowscript});
    if let Some(anchors) = scope_anchors {
        result["scope_anchors"] = json!(anchors);
    }
    result
}

fn hub_scope_anchors(response: &Value) -> Option<Vec<String>> {
    response
        .get("scope_anchors")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .collect()
        })
}

/// Drops the command lists (they can be huge) and records how many there were.
fn without_commands(mut result: Value) -> Value {
    if let Some(object) = result.as_object_mut() {
        let count = object
            .get("commands")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        for key in BULKY_RESULT_KEYS {
            object.remove(*key);
        }
        object.insert("command_count".into(), json!(count));
    }
    result
}

async fn get_flowscript(ctx: Ctx, args: Value) -> Result<Value, String> {
    let target = AppTarget::resolve(&ctx, &args).await?;
    let board_id = required(&args, "board_id", "boardId")?;
    let node_ids = string_list(&args, "node_ids")?.filter(|ids| !ids.is_empty());
    let file = optional_string(&args, "file");
    if node_ids.is_some() && file.is_some() {
        return Err("Pass either node_ids or file, not both.".into());
    }
    let version = parse_version(&args, "version")?;
    let anchors = boolean(&args, "anchors", "anchors", true);

    if target.local {
        if let Some(node_ids) = node_ids {
            let scoped_read = board::get_flowscript_scoped(
                target.app(),
                target.app_id.clone(),
                board_id.clone(),
                node_ids,
                version,
                Some(anchors),
            )
            .await
            .map_err(err)?;
            return Ok(scoped(
                scoped_read.flowscript,
                Some(scoped_read.scope_anchors),
                &board_id,
            ));
        }
        if let Some(file) = file {
            let file_read = board::get_flowscript_file(
                target.app(),
                target.app_id.clone(),
                board_id.clone(),
                file,
                version,
                Some(anchors),
            )
            .await
            .map_err(err)?;
            return Ok(scoped(
                file_read.flowscript,
                Some(file_read.scope_anchors),
                &board_id,
            ));
        }
        let source = board::get_flowscript(
            target.app(),
            target.app_id.clone(),
            board_id.clone(),
            version,
            Some(anchors),
        )
        .await
        .map_err(err)?;
        return Ok(scoped(source, None, &board_id));
    }

    let mut query = vec![format!("anchors={anchors}")];
    if let Some((major, minor, patch)) = version {
        query.push(format!("version={major}_{minor}_{patch}"));
    }
    if let Some(node_ids) = node_ids {
        query.push(format!("node_ids={}", segment(&node_ids.join(","))));
    }
    if let Some(file) = file {
        query.push(format!("file={}", segment(&file)));
    }
    let response = target
        .hub(
            Method::GET,
            &format!(
                "/board/{}/flowscript?{}",
                segment(&board_id),
                query.join("&")
            ),
            None,
        )
        .await?;
    let source = response
        .get("flowscript")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("The hub returned no FlowScript for board {board_id}."))?
        .to_owned();
    Ok(scoped(source, hub_scope_anchors(&response), &board_id))
}

async fn parse_only_check(flowscript: String, board_id: &str, note: &str) -> Result<Value, String> {
    let diagnostics = to_json(board::lint_flowscript(flowscript).await.map_err(err)?)?;
    let valid = diagnostics.as_array().is_some_and(Vec::is_empty);
    Ok(json!({
        "board_id": board_id,
        "check": "parse_only",
        "note": note,
        "parse_valid": valid,
        "diagnostics": diagnostics,
    }))
}

async fn check_flowscript(ctx: Ctx, args: Value) -> Result<Value, String> {
    let target = AppTarget::resolve(&ctx, &args).await?;
    let board_id = required(&args, "board_id", "boardId")?;
    let flowscript = flowscript_source(&args)?;
    let scope_anchors = string_list(&args, "scope_anchors")?;
    let module = optional_string(&args, "module");

    let reconciled = board::check_flowscript_reconcile(
        target.app(),
        target.app_id.clone(),
        board_id.clone(),
        flowscript.clone(),
        scope_anchors,
        module,
    )
    .await;
    match reconciled {
        Ok(result) => {
            let mut result = without_commands(to_json(&result)?);
            if let Some(object) = result.as_object_mut() {
                object.insert("board_id".into(), json!(board_id));
                object.insert(
                    "check".into(),
                    json!(if target.local {
                        "full"
                    } else {
                        "full_against_local_copy"
                    }),
                );
            }
            Ok(result)
        }
        Err(error) if target.local => Err(format!("Checking board {board_id} failed: {error}")),
        Err(_) => {
            parse_only_check(
                flowscript,
                &board_id,
                "The hub has no dry-run endpoint and this online board is not available on this device, so only the syntax was checked. apply_flowscript reports the full result.",
            )
            .await
        }
    }
}

async fn apply_flowscript(ctx: Ctx, args: Value) -> Result<Value, String> {
    let target = AppTarget::resolve(&ctx, &args).await?;
    let board_id = required(&args, "board_id", "boardId")?;
    let flowscript = flowscript_source(&args)?;
    let allow_deletions = boolean(&args, "allow_deletions", "allowDeletions", false);
    let scope_anchors = string_list(&args, "scope_anchors")?;
    let module = optional_string(&args, "module");
    let current_layer = optional_string(&args, "current_layer");

    let result = if target.local {
        board::get_board(target.app(), target.app_id.clone(), board_id.clone(), None)
            .await
            .map_err(|error| format!("Board {board_id} could not be opened: {error}"))?;
        let applied = board::apply_flowscript(
            target.app(),
            target.app_id.clone(),
            board_id.clone(),
            flowscript,
            current_layer,
            None,
            Some(allow_deletions),
            scope_anchors,
            module,
        )
        .await
        .map_err(|error| format!("FlowScript was not applied to board {board_id}: {error}"))?;
        without_commands(to_json(&applied)?)
    } else {
        let body = json!({
            "flowscript": flowscript,
            "current_layer": current_layer,
            "allow_deletions": allow_deletions,
            "origin": "agent",
            "scope_anchors": scope_anchors,
            "module": module,
        });
        let response = target
            .hub(
                Method::POST,
                &format!("/board/{}/flowscript/apply", segment(&board_id)),
                Some(&body),
            )
            .await?;
        without_commands(response)
    };

    let mut result = match result {
        Value::Object(result) => result,
        _ => Map::new(),
    };
    let applied = result
        .get("command_count")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        > 0;
    let rejected = !applied
        && result
            .get("diagnostics")
            .and_then(Value::as_array)
            .is_some_and(|items| !items.is_empty());
    result.insert(
        "status".into(),
        json!(if rejected { "error" } else { "ok" }),
    );
    result.insert("applied".into(), json!(applied));
    result.insert("board_id".into(), json!(board_id));
    result.insert("offline".into(), json!(target.local));
    Ok(Value::Object(result))
}

async fn lint_flowscript(_ctx: Ctx, args: Value) -> Result<Value, String> {
    let diagnostics = to_json(
        board::lint_flowscript(flowscript_source(&args)?)
            .await
            .map_err(err)?,
    )?;
    let valid = diagnostics.as_array().is_some_and(Vec::is_empty);
    Ok(json!({"valid": valid, "diagnostics": diagnostics}))
}

async fn format_flowscript(_ctx: Ctx, args: Value) -> Result<Value, String> {
    let anchors = boolean(&args, "anchors", "anchors", true);
    let formatted = board::format_flowscript(flowscript_source(&args)?, Some(anchors))
        .await
        .map_err(err)?;
    Ok(json!({"flowscript": formatted}))
}

pub(super) fn tools() -> Vec<Tool> {
    let board_id = json!({"type": "string", "description": "Board id from list_boards."});
    let scope_anchors = json!({"type": "array", "items": {"type": "string"}, "description": "scope_anchors returned by the scoped get_flowscript read the source came from. Board sections outside them are left untouched instead of being treated as deleted."});
    let module = json!({"type": "string", "description": "Module layer id when the source is that module's file (get_flowscript with file). Requires scope_anchors."});
    vec![
        tool(
            "get_flowscript",
            Effect::Read,
            "Read a board as FlowScript source with //@n anchors. Edit it, then run check_flowscript and apply_flowscript. Pass node_ids or file to read only a slice of a large board and get the scope_anchors to send back.",
            app_object(
                json!({
                    "board_id": board_id,
                    "node_ids": {"type": "array", "items": {"type": "string"}, "description": "Read only the events and functions containing these nodes; also returns scope_anchors."},
                    "file": {"type": "string", "description": "Read one file: \"main\" (board root) or a module layer id. Also returns scope_anchors."},
                    "version": {"description": "Published version to read, [major, minor, patch] or \"1.0.3\". Default: the current draft."},
                    "anchors": {"type": "boolean", "description": "Include //@n anchors, default true. Keep them when editing."},
                }),
                &["board_id"],
            ),
            get_flowscript,
        )
        .large(),
        tool(
            "check_flowscript",
            Effect::Read,
            "Dry-run FlowScript against a board without changing it: returns parse and reconcile diagnostics, corrections, warnings and what would change. Run it before apply_flowscript.",
            app_object(
                json!({
                    "board_id": board_id,
                    "flowscript": {"type": "string"},
                    "scope_anchors": scope_anchors,
                    "module": module,
                }),
                &["board_id", "flowscript"],
            ),
            check_flowscript,
        ),
        tool(
            "apply_flowscript",
            Effect::Write,
            "Apply FlowScript to a board. Keep every //@n anchor of code you keep; code missing from the source is only deleted when allow_deletions is true. Refused while FlowPilot holds the board. Returns diagnostics, corrections, warnings and changes, not the raw command list.",
            app_object(
                json!({
                    "board_id": board_id,
                    "flowscript": {"type": "string"},
                    "allow_deletions": {"type": "boolean", "description": "Allow removing nodes, events and functions absent from the source. Default false."},
                    "scope_anchors": scope_anchors,
                    "module": module,
                    "current_layer": {"type": "string", "description": "Layer id the source belongs to, when editing inside a layer instead of the board root."},
                }),
                &["board_id", "flowscript"],
            ),
            apply_flowscript,
        ),
        tool(
            "lint_flowscript",
            Effect::Read,
            "Check FlowScript syntax only, without a board. Returns positioned errors.",
            object(json!({"flowscript": {"type": "string"}}), &["flowscript"]),
            lint_flowscript,
        ),
        tool(
            "format_flowscript",
            Effect::Read,
            "Reformat FlowScript into its canonical layout. Fails on a syntax error.",
            object(
                json!({
                    "flowscript": {"type": "string"},
                    "anchors": {"type": "boolean", "description": "Keep //@n anchors, default true."},
                }),
                &["flowscript"],
            ),
            format_flowscript,
        )
        .large(),
    ]
}
