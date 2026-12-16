use crate::{
    entity::page,
    error::ApiError,
    middleware::jwt::AppUser,
    permission::global_permission::GlobalPermission,
    routes::app::{
        board::assessment::{app_wasm_nodes, assess_boards, facts_with},
        board::summaries::BoardSummary,
        events::db::{filter_event_list_execution, filter_event_secrets, get_events_for_app},
        page::get_pages::PageInfo,
    },
    state::AppState,
};
use axum::{
    Extension, Json,
    extract::{Path, State},
};
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
use serde::Serialize;
use std::collections::HashMap;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventSummary {
    pub id: String,
    pub name: String,
    pub description: String,
    pub board_id: String,
    pub event_type: String,
    pub active: bool,
    pub priority: u32,
    pub route: Option<String>,
    pub is_default: bool,
    pub version: (u32, u32, u32),
    pub default_page_id: Option<String>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppContentResponse {
    pub boards: Vec<BoardSummary>,
    pub events: Vec<EventSummary>,
    pub pages: Vec<PageInfo>,
}

#[utoipa::path(
    get,
    path = "/admin/publication/apps/{app_id}/content",
    tag = "admin",
    description = "Get board summaries, events, and pages for an app under publication review.",
    params(
        ("app_id" = String, Path, description = "Application ID")
    ),
    responses(
        (status = 200, description = "App content overview", body = Object),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Forbidden")
    )
)]
#[tracing::instrument(
    name = "GET /admin/publication/apps/{app_id}/content",
    skip(state, user)
)]
pub async fn get_app_content(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(app_id): Path<String>,
) -> Result<Json<AppContentResponse>, ApiError> {
    user.check_global_permission(&state, GlobalPermission::ReadPublishing)
        .await?;

    // Load the app from master storage
    let app = state.master_app("admin", &app_id, &state).await?;

    // Fetch pages from DB
    let all_pages: Vec<page::Model> = page::Entity::find()
        .filter(page::Column::AppId.eq(&app_id))
        .all(&state.db)
        .await?;

    let pages: Vec<PageInfo> = all_pages
        .iter()
        .map(|p| PageInfo::from_row(&app_id, p))
        .collect();

    let mut pages_by_board: HashMap<String, Vec<PageInfo>> = HashMap::new();
    for p in &all_pages {
        if let Some(ref board_id) = p.board_id {
            pages_by_board
                .entry(board_id.clone())
                .or_default()
                .push(PageInfo::from_row(&app_id, p));
        }
    }

    let wasm_nodes = app_wasm_nodes(&state, &app_id).await;
    let mut boards = Vec::with_capacity(app.boards.len());
    let mut facts = HashMap::with_capacity(app.boards.len());
    for board_id in app.boards.iter() {
        let board = match app.open_board(board_id.clone(), Some(false), None).await {
            Ok(b) => b,
            Err(_) => continue,
        };
        let board = board.snapshot();
        let board_facts = facts_with(&state, &wasm_nodes, &board);
        let pages = pages_by_board.remove(&board.id).unwrap_or_default();
        boards.push(BoardSummary::from_board(&board, &board_facts, pages));
        facts.insert(board.id.clone(), board_facts);
    }
    let mut assessments = assess_boards(&state, &app_id, &facts).await?;
    for board in &mut boards {
        board.assessment = assessments.remove(&board.id);
    }

    // Fetch events and strip secrets
    let events: Vec<EventSummary> = get_events_for_app(&state.db, &app_id)
        .await?
        .into_iter()
        .map(filter_event_secrets)
        .map(filter_event_list_execution)
        .map(|e| EventSummary {
            id: e.id,
            name: e.name,
            description: e.description,
            board_id: e.board_id,
            event_type: e.event_type,
            active: e.active,
            priority: e.priority,
            route: e.route,
            is_default: e.is_default,
            version: e.event_version,
            default_page_id: e.default_page_id,
        })
        .collect();

    Ok(Json(AppContentResponse {
        boards,
        events,
        pages,
    }))
}
