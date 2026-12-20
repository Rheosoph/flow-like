use crate::{
    audit_branch, ensure_permission,
    error::ApiError,
    middleware::jwt::AppUser,
    permission::role_permission::RolePermissions,
    routes::app::{
        board::{
            sealed_commands::{CommandSeal, SealedCommand},
            sink_rebind::{rebind_latest_sinks, try_rebind_latest_sinks},
            summary_row::save_board_and_refresh_summary,
            sync_board::seed_board_revision,
        },
        wasm_catalog::{
            app_wasm_nodes_cached, hydrate_board_wasm_metadata, sanitize_wasm_command_metadata,
        },
    },
    state::AppState,
};
use axum::{
    Extension, Json,
    extract::{Path, State},
};
use flow_like_types::anyhow;
use serde::Deserialize;
use utoipa::ToSchema;

#[derive(Clone, Deserialize, ToSchema)]
pub struct ExecuteCommandsBody {
    /// The commands of one recorded change, exactly as the response that produced them
    /// returned them, `__sealed` included.
    #[schema(value_type = Vec<Object>)]
    pub commands: Vec<SealedCommand>,
}

#[utoipa::path(
    patch,
    path = "/apps/{app_id}/board/{board_id}/undo",
    tag = "boards",
    params(
        ("app_id" = String, Path, description = "Application ID"),
        ("board_id" = String, Path, description = "Board ID")
    ),
    request_body = ExecuteCommandsBody,
    responses(
        (status = 200, description = "Undo operation completed"),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Forbidden"),
        (status = 404, description = "Board not found"),
        (status = 422, description = "The change carries protected values that were sealed for another board or can no longer be read. Nothing was changed."),
        (status = 423, description = "Another writer holds this board's mutation lease (code BOARD_LOCKED). Nothing was written; retry the identical request shortly."),
        (status = 503, description = "The event triggers that run this board could not be switched to run as you first (code SINK_REBIND_UNAVAILABLE). Nothing was written; retry the identical request shortly.")
    )
)]
#[tracing::instrument(
    name = "PATCH /apps/{app_id}/board/{board_id}/undo",
    skip(state, user, params)
)]
pub async fn undo_board(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path((app_id, board_id)): Path<(String, String)>,
    Json(params): Json<ExecuteCommandsBody>,
) -> Result<Json<()>, ApiError> {
    let permission = ensure_permission!(user, &app_id, &state, RolePermissions::WriteBoards);
    let sub = permission.sub()?;
    let mut commands = CommandSeal::new(&state, &app_id, &board_id).open(params.commands)?;
    let mutation_guard = state.board_mutation_guard(&app_id, &board_id).await?;

    let mut board = state
        .master_board(&sub, &app_id, &board_id, &state, None)
        .await?;

    let flow_state = board
        .app_state
        .clone()
        .ok_or(ApiError::internal_error(anyhow!(
            "No app state found for board"
        )))?
        .clone();
    let wasm = app_wasm_nodes_cached(&state, &app_id).await?;
    let builtin_nodes = state.registry.as_ref().get_nodes_shared();
    if hydrate_board_wasm_metadata(&mut board, &wasm.nodes, &builtin_nodes) {
        board.mark_changed();
    }
    sanitize_wasm_command_metadata(&mut commands, &wasm.nodes, &builtin_nodes)?;

    let command_count = commands.len();
    board.undo(commands, flow_state.clone()).await?;

    if command_count > 0 {
        try_rebind_latest_sinks(&state, &app_id, &board_id, &user).await?;
    }
    mutation_guard.ensure_held()?;
    let saved = save_board_and_refresh_summary(&state, &app_id, &board).await?;
    if command_count > 0 {
        rebind_latest_sinks(&state, &app_id, &board_id, &user).await;
    }
    drop(mutation_guard);
    seed_board_revision(&state, &app_id, &board_id, board, &saved).await;

    if command_count > 0 {
        audit_branch!(
            state,
            user,
            app_id,
            "board.commands.undo",
            "Board",
            board_id,
            serde_json::json!({ "command_count": command_count })
        );
    }

    Ok(Json(()))
}

#[utoipa::path(
    patch,
    path = "/apps/{app_id}/board/{board_id}/redo",
    tag = "boards",
    params(
        ("app_id" = String, Path, description = "Application ID"),
        ("board_id" = String, Path, description = "Board ID")
    ),
    request_body = ExecuteCommandsBody,
    responses(
        (status = 200, description = "Redo operation completed"),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Forbidden"),
        (status = 404, description = "Board not found"),
        (status = 422, description = "The change carries protected values that were sealed for another board or can no longer be read. Nothing was changed."),
        (status = 423, description = "Another writer holds this board's mutation lease (code BOARD_LOCKED). Nothing was written; retry the identical request shortly."),
        (status = 503, description = "The event triggers that run this board could not be switched to run as you first (code SINK_REBIND_UNAVAILABLE). Nothing was written; retry the identical request shortly.")
    )
)]
#[tracing::instrument(
    name = "PATCH /apps/{app_id}/board/{board_id}/redo",
    skip(state, user, params)
)]
pub async fn redo_board(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path((app_id, board_id)): Path<(String, String)>,
    Json(params): Json<ExecuteCommandsBody>,
) -> Result<Json<()>, ApiError> {
    let permission = ensure_permission!(user, &app_id, &state, RolePermissions::WriteBoards);
    let sub = permission.sub()?;
    let mut commands = CommandSeal::new(&state, &app_id, &board_id).open(params.commands)?;
    let mutation_guard = state.board_mutation_guard(&app_id, &board_id).await?;

    let mut board = state
        .master_board(&sub, &app_id, &board_id, &state, None)
        .await?;

    let flow_state = board
        .app_state
        .clone()
        .ok_or(ApiError::internal_error(anyhow!(
            "No app state found for board"
        )))?
        .clone();
    let wasm = app_wasm_nodes_cached(&state, &app_id).await?;
    let builtin_nodes = state.registry.as_ref().get_nodes_shared();
    if hydrate_board_wasm_metadata(&mut board, &wasm.nodes, &builtin_nodes) {
        board.mark_changed();
    }
    sanitize_wasm_command_metadata(&mut commands, &wasm.nodes, &builtin_nodes)?;

    let command_count = commands.len();
    board.redo(commands, flow_state.clone()).await?;

    if command_count > 0 {
        try_rebind_latest_sinks(&state, &app_id, &board_id, &user).await?;
    }
    mutation_guard.ensure_held()?;
    let saved = save_board_and_refresh_summary(&state, &app_id, &board).await?;
    if command_count > 0 {
        rebind_latest_sinks(&state, &app_id, &board_id, &user).await;
    }
    drop(mutation_guard);
    seed_board_revision(&state, &app_id, &board_id, board, &saved).await;

    if command_count > 0 {
        audit_branch!(
            state,
            user,
            app_id,
            "board.commands.redo",
            "Board",
            board_id,
            serde_json::json!({ "command_count": command_count })
        );
    }

    Ok(Json(()))
}
