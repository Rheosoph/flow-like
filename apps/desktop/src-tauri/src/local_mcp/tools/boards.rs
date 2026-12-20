use super::{
    AppTarget, Ctx, Effect, Tool, app_object, err, limit, optional_string, required, segment,
    to_json, tool,
};
use crate::functions::{app, flow::board};
use flow_like::flow::{
    board::{ExecutionMode, ExecutionStage, VersionType},
    execution::LogLevel,
};
use reqwest::Method;
use serde_json::{Value, json};
use std::time::SystemTime;

const MAX_BOARDS: usize = 200;

fn choice<T: Clone>(args: &Value, key: &str, options: &[(&str, T)]) -> Result<Option<T>, String> {
    let Some(raw) = optional_string(args, key) else {
        return Ok(None);
    };
    let wanted = raw.trim().to_ascii_lowercase();
    options
        .iter()
        .find(|(name, _)| name.to_ascii_lowercase() == wanted)
        .map(|(_, value)| Some(value.clone()))
        .ok_or_else(|| {
            let names = options.iter().map(|(name, _)| *name).collect::<Vec<_>>();
            format!("Invalid {key} '{raw}'. Use one of: {}.", names.join(", "))
        })
}

fn stage(args: &Value) -> Result<Option<ExecutionStage>, String> {
    choice(
        args,
        "stage",
        &[
            ("Dev", ExecutionStage::Dev),
            ("Int", ExecutionStage::Int),
            ("QA", ExecutionStage::QA),
            ("PreProd", ExecutionStage::PreProd),
            ("Prod", ExecutionStage::Prod),
        ],
    )
}

fn log_level(args: &Value) -> Result<Option<LogLevel>, String> {
    choice(
        args,
        "log_level",
        &[
            ("Debug", LogLevel::Debug),
            ("Info", LogLevel::Info),
            ("Warn", LogLevel::Warn),
            ("Error", LogLevel::Error),
            ("Fatal", LogLevel::Fatal),
        ],
    )
}

fn execution_mode(args: &Value) -> Result<Option<ExecutionMode>, String> {
    choice(
        args,
        "execution_mode",
        &[
            ("Hybrid", ExecutionMode::Hybrid),
            ("Remote", ExecutionMode::Remote),
            ("Local", ExecutionMode::Local),
        ],
    )
}

fn version_type(args: &Value) -> Result<VersionType, String> {
    choice(
        args,
        "version_type",
        &[
            ("Major", VersionType::Major),
            ("Minor", VersionType::Minor),
            ("Patch", VersionType::Patch),
        ],
    )?
    .ok_or_else(|| "This operation requires version_type (Major, Minor or Patch).".into())
}

/// Accepts `[1,0,3]` or `"1.0.3"` / `"1_0_3"`.
pub(super) fn parse_version(args: &Value, key: &str) -> Result<Option<(u32, u32, u32)>, String> {
    let invalid = || format!("Invalid {key}: expected [major, minor, patch] or \"1.0.3\".");
    let parts: Vec<u32> = match args.get(key) {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| item.as_u64().and_then(|n| u32::try_from(n).ok()))
            .collect::<Option<_>>()
            .ok_or_else(invalid)?,
        Some(Value::String(text)) => text
            .split(['.', '_'])
            .map(|part| part.trim().parse().ok())
            .collect::<Option<_>>()
            .ok_or_else(invalid)?,
        Some(_) => return Err(invalid()),
    };
    match parts[..] {
        [major, minor, patch] => Ok(Some((major, minor, patch))),
        _ => Err(invalid()),
    }
}

fn authoritative_time(response: &Value) -> Option<SystemTime> {
    response
        .get("updated_at")
        .and_then(|value| serde_json::from_value(value.clone()).ok())
}

async fn local_summaries(target: &AppTarget) -> Result<Vec<app::LocalBoardSummary>, String> {
    app::get_app_board_summaries(target.app(), target.app_id.clone(), Some(false), None, None)
        .await
        .map_err(err)
}

async fn list_boards(ctx: Ctx, args: Value) -> Result<Value, String> {
    let target = AppTarget::resolve(&ctx, &args).await?;
    let boards = if target.local {
        to_json(
            app::get_app_board_summaries(
                target.app(),
                target.app_id.clone(),
                Some(true),
                None,
                None,
            )
            .await
            .map_err(err)?,
        )?
    } else {
        target
            .hub(Method::GET, "/board/summaries?include=node_types", None)
            .await?
    };
    let mut boards = match boards {
        Value::Array(boards) => boards,
        _ => return Err("The board list could not be read as an array.".into()),
    };
    let total = boards.len();
    boards.truncate(limit(&args, "limit", "limit", MAX_BOARDS, MAX_BOARDS));
    Ok(json!({
        "app_id": target.app_id,
        "offline": target.local,
        "total": total,
        "boards": boards,
    }))
}

async fn create_board(ctx: Ctx, args: Value) -> Result<Value, String> {
    let target = AppTarget::resolve(&ctx, &args).await?;
    let name = required(&args, "name", "name")?;
    let description = optional_string(&args, "description").unwrap_or_default();
    let stage = stage(&args)?;
    let log_level = log_level(&args)?;
    let execution_mode = execution_mode(&args)?;
    let board_id = flow_like_types::create_id();

    let authoritative = if target.local {
        None
    } else {
        let body = json!({
            "name": name,
            "description": description,
            "stage": stage.as_ref().map(to_json).transpose()?,
            "log_level": log_level.as_ref().map(to_json).transpose()?,
            "execution_mode": execution_mode.as_ref().map(to_json).transpose()?,
        });
        let response = target
            .hub(
                Method::PUT,
                &format!("/board/{}", segment(&board_id)),
                Some(&body),
            )
            .await?;
        Some(authoritative_time(&response))
    };

    let mirrored = app::upsert_board(
        target.app(),
        target.app_id.clone(),
        Some(board_id.clone()),
        name.clone(),
        description,
        log_level,
        stage,
        execution_mode,
        None,
        None,
        authoritative.flatten(),
    )
    .await;
    match mirrored {
        Err(error) if target.local => return Err(err(error)),
        Err(error) => tracing::debug!(
            "Local MCP: board {board_id} created on the hub, local copy not created: {error}"
        ),
        Ok(()) => {}
    }
    Ok(json!({
        "status": "ok",
        "app_id": target.app_id,
        "board_id": board_id,
        "name": name,
        "offline": target.local,
    }))
}

async fn update_board(ctx: Ctx, args: Value) -> Result<Value, String> {
    let target = AppTarget::resolve(&ctx, &args).await?;
    let board_id = required(&args, "board_id", "boardId")?;
    let name = optional_string(&args, "name");
    let description = args
        .get("description")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let stage = stage(&args)?;
    let log_level = log_level(&args)?;
    let execution_mode = execution_mode(&args)?;
    if name.is_none()
        && description.is_none()
        && stage.is_none()
        && log_level.is_none()
        && execution_mode.is_none()
    {
        return Err(
            "Nothing to update. Pass at least one of: name, description, stage, log_level, execution_mode."
                .into(),
        );
    }

    let existing = local_summaries(&target)
        .await?
        .into_iter()
        .find(|summary| summary.id == board_id);
    if target.local && existing.is_none() {
        return Err(format!(
            "Board {board_id} was not found in app {}.",
            target.app_id
        ));
    }

    let authoritative = if target.local {
        None
    } else {
        let body = json!({
            "name": name,
            "description": description,
            "stage": stage.as_ref().map(to_json).transpose()?,
            "log_level": log_level.as_ref().map(to_json).transpose()?,
            "execution_mode": execution_mode.as_ref().map(to_json).transpose()?,
        });
        let response = target
            .hub(
                Method::PUT,
                &format!("/board/{}", segment(&board_id)),
                Some(&body),
            )
            .await?;
        Some(authoritative_time(&response))
    };

    // An online board that was never mirrored locally stays unmirrored: upserting would create an
    // empty placeholder instead of the hub's graph.
    let mirrored = if let Some(existing) = existing {
        app::upsert_board(
            target.app(),
            target.app_id.clone(),
            Some(board_id.clone()),
            name.unwrap_or(existing.name),
            description.unwrap_or(existing.description),
            log_level,
            stage,
            execution_mode,
            None,
            None,
            authoritative.flatten(),
        )
        .await
        .map_err(err)?;
        true
    } else {
        false
    };
    Ok(json!({
        "status": "ok",
        "app_id": target.app_id,
        "board_id": board_id,
        "offline": target.local,
        "local_mirror_updated": mirrored,
    }))
}

async fn delete_board(ctx: Ctx, args: Value) -> Result<Value, String> {
    let target = AppTarget::resolve(&ctx, &args).await?;
    let board_id = required(&args, "board_id", "boardId")?;
    if target.local {
        app::delete_app_board(target.app(), target.app_id.clone(), board_id.clone())
            .await
            .map_err(|error| format!("Board {board_id} was not deleted: {error}"))?;
    } else {
        target
            .hub(
                Method::DELETE,
                &format!("/board/{}", segment(&board_id)),
                None,
            )
            .await?;
        if let Err(error) =
            app::delete_app_board(target.app(), target.app_id.clone(), board_id.clone()).await
        {
            tracing::warn!(
                "board {board_id}: local mirror removal failed after hub delete: {error}"
            );
        }
    }
    Ok(json!({
        "status": "ok",
        "app_id": target.app_id,
        "deleted_board_id": board_id,
        "offline": target.local,
    }))
}

async fn list_board_versions(ctx: Ctx, args: Value) -> Result<Value, String> {
    let target = AppTarget::resolve(&ctx, &args).await?;
    let board_id = required(&args, "board_id", "boardId")?;
    let versions = if target.local {
        to_json(
            board::get_board_version_infos(target.app(), target.app_id.clone(), board_id.clone())
                .await
                .map_err(err)?,
        )?
    } else {
        target
            .hub(
                Method::GET,
                &format!("/board/{}/version/info", segment(&board_id)),
                None,
            )
            .await?
    };
    Ok(json!({"board_id": board_id, "offline": target.local, "versions": versions}))
}

async fn create_board_version(ctx: Ctx, args: Value) -> Result<Value, String> {
    let target = AppTarget::resolve(&ctx, &args).await?;
    let board_id = required(&args, "board_id", "boardId")?;
    let kind = version_type(&args)?;
    let version = if target.local {
        to_json(
            board::create_board_version(
                target.app(),
                target.app_id.clone(),
                board_id.clone(),
                kind,
                None,
            )
            .await
            .map_err(err)?,
        )?
    } else {
        let kind = to_json(kind)?;
        let kind = kind.as_str().unwrap_or("Patch");
        target
            .hub(
                Method::PATCH,
                &format!("/board/{}?version_type={kind}", segment(&board_id)),
                None,
            )
            .await?
    };
    Ok(json!({
        "status": "ok",
        "board_id": board_id,
        "offline": target.local,
        "version": version,
    }))
}

pub(super) fn tools() -> Vec<Tool> {
    vec![
        tool(
            "list_boards",
            Effect::Read,
            "List an app's boards with id, name, stage, version, node counts and the node types each uses.",
            app_object(
                json!({"limit": {"type": "integer", "description": "Maximum boards to return, default and maximum 200."}}),
                &[],
            ),
            list_boards,
        ),
        tool(
            "create_board",
            Effect::Write,
            "Create an empty board in an app and return its board_id. Fill it with FlowScript through apply_flowscript.",
            app_object(
                json!({
                    "name": {"type": "string"},
                    "description": {"type": "string"},
                    "stage": {"type": "string", "enum": ["Dev", "Int", "QA", "PreProd", "Prod"], "description": "Default Dev."},
                    "log_level": {"type": "string", "enum": ["Debug", "Info", "Warn", "Error", "Fatal"]},
                    "execution_mode": {"type": "string", "enum": ["Hybrid", "Remote", "Local"], "description": "Where runs execute."},
                }),
                &["name"],
            ),
            create_board,
        ),
        tool(
            "update_board",
            Effect::Write,
            "Change a board's name, description, stage, log level or execution mode without touching its graph. Only the fields passed change.",
            app_object(
                json!({
                    "board_id": {"type": "string"},
                    "name": {"type": "string"},
                    "description": {"type": "string"},
                    "stage": {"type": "string", "enum": ["Dev", "Int", "QA", "PreProd", "Prod"]},
                    "log_level": {"type": "string", "enum": ["Debug", "Info", "Warn", "Error", "Fatal"]},
                    "execution_mode": {"type": "string", "enum": ["Hybrid", "Remote", "Local"]},
                }),
                &["board_id"],
            ),
            update_board,
        ),
        tool(
            "delete_board",
            Effect::Destructive,
            "Delete a board and its graph. An app's last board cannot be deleted. Irreversible; online boards are removed on the hub.",
            app_object(json!({"board_id": {"type": "string"}}), &["board_id"]),
            delete_board,
        ),
        tool(
            "list_board_versions",
            Effect::Read,
            "List a board's published versions with publish time and publisher.",
            app_object(json!({"board_id": {"type": "string"}}), &["board_id"]),
            list_board_versions,
        ),
        tool(
            "create_board_version",
            Effect::Write,
            "Publish the board's current graph as a new version (Major, Minor or Patch bump) and return the version number.",
            app_object(
                json!({
                    "board_id": {"type": "string"},
                    "version_type": {"type": "string", "enum": ["Major", "Minor", "Patch"]},
                }),
                &["board_id", "version_type"],
            ),
            create_board_version,
        ),
    ]
}
