use crate::{
    audit::TxnAudit, audit_branch_in, ensure_permission, entity::page, error::ApiError,
    middleware::jwt::AppUser, permission::role_permission::RolePermissions, state::AppState,
};
use axum::{
    Extension, Json,
    extract::{Path, Query, State},
};
use sea_orm::sea_query::ExprTrait;
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
use serde::Deserialize;
use utoipa::IntoParams;

#[derive(Debug, Deserialize, IntoParams)]
pub struct PageBoardQuery {
    /// Exact owning board. A mismatch is rejected instead of deleting a same-id page elsewhere.
    pub board_id: Option<String>,
}

#[utoipa::path(
    delete,
    path = "/apps/{app_id}/pages/{page_id}",
    tag = "pages",
    params(
        ("app_id" = String, Path, description = "Application ID"),
        ("page_id" = String, Path, description = "Page ID"),
        PageBoardQuery
    ),
    responses(
        (status = 200, description = "Page deleted"),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Forbidden"),
        (status = 423, description = "Another writer holds this board's mutation lease (code BOARD_LOCKED). Nothing was written; retry the identical request shortly.")
    )
)]
#[tracing::instrument(name = "DELETE /apps/{app_id}/pages/{page_id}", skip(state, user))]
pub async fn delete_page(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path((app_id, page_id)): Path<(String, String)>,
    Query(params): Query<PageBoardQuery>,
) -> Result<Json<()>, ApiError> {
    let permission = ensure_permission!(user, &app_id, &state, RolePermissions::WriteBoards);
    let sub = permission.sub()?;

    // Resolve credentials and storage before taking mutation locks so lock holders never wait for
    // another pooled database connection during app setup.
    let app = state
        .scoped_app(
            &sub,
            &app_id,
            &state,
            crate::credentials::CredentialsAccess::EditApp,
        )
        .await?;

    // Match upsert's lock order: global page id first, then the owning board discovered below.
    // The lease stays held through storage cleanup and DB deletion so a concurrent upsert cannot
    // recreate or move the id between those two operations.
    let mut page_id_guard = super::page_id_mutation_guard(&state, &page_id).await?;

    // Delete the storage object via the owning board so legacy
    // app-level copies are evicted alongside the canonical board-scoped
    // file (`Board::delete_page` removes both). If we can't determine
    // the board (e.g. orphaned row, board missing) the DB delete still
    // proceeds — leaving a stale blob is preferable to refusing to
    // remove the row.
    let row = page::Entity::find_by_id(&page_id)
        .filter(page::Column::AppId.eq(&app_id))
        .one(&state.db)
        .await?;
    let board_id = row.and_then(|row| row.board_id);
    if let Some(requested_board_id) = params.board_id.filter(|id| !id.trim().is_empty())
        && board_id.as_deref() != Some(requested_board_id.as_str())
    {
        return Err(ApiError::NOT_FOUND);
    }
    if let Some(board_id) = board_id.as_deref() {
        page_id_guard
            .acquire_additional_board(&state, &app_id, board_id)
            .await?;
    }

    if let Some(board_id) = board_id {
        match app.open_board(board_id.clone(), None, None).await {
            Ok(board) => {
                page_id_guard.ensure_held()?;
                let mut board_guard = board.write().await;
                if let Err(error) = board_guard.delete_page(&page_id, None).await {
                    if let Some(upgrade) = ApiError::from_board_format_error(&error) {
                        return Err(upgrade);
                    }
                    tracing::warn!(
                        "delete_page storage cleanup failed for board {}: {error}",
                        board_id
                    );
                }
                page_id_guard.ensure_held()?;
                if let Err(error) = board_guard.save(None).await {
                    if let Some(upgrade) = ApiError::from_board_format_error(&error) {
                        return Err(upgrade);
                    }
                    tracing::warn!("delete_page board save failed for {}: {error}", board_id);
                }
            }
            Err(error) => {
                if let Some(upgrade) = ApiError::from_board_format_error(&error) {
                    return Err(upgrade);
                }
                tracing::warn!(
                    "delete_page could not open board {} for page {}; DB row will still be removed: {error}",
                    board_id,
                    page_id
                );
            }
        }
    } else {
        tracing::warn!(
            "delete_page found no board_id for page {} — DB row will still be removed",
            page_id
        );
    }

    let audit = TxnAudit::resolve(&state, &user).await;
    state
        .transaction(|txn| {
            let app_id = app_id.clone();
            let page_id = page_id.clone();
            let audit = audit.clone();
            Box::pin(async move {
                page::Entity::delete_many()
                    .filter(
                        page::Column::AppId
                            .eq(app_id.clone())
                            .and(page::Column::Id.eq(page_id.clone())),
                    )
                    .exec(txn)
                    .await?;
                audit_branch_in!(txn, audit, app_id, "page.delete", "Page", page_id)?;
                Ok::<(), ApiError>(())
            })
        })
        .await?;

    page_id_guard.release().await;
    Ok(Json(()))
}
