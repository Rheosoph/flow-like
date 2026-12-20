use crate::{
    ensure_permission, entity::app_board_score, entity::page, error::ApiError,
    middleware::jwt::AppUser, permission::role_permission::RolePermissions, state::AppState,
};
use axum::{
    Extension, Json,
    extract::{Path, Query, State},
};
use flow_like::flow::assessment::{BoardAssessment, FlowFacts};
use flow_like::flow::board::{Board, ExecutionMode, ExecutionStage};
use flow_like::flow::execution::LogLevel;
use futures::{StreamExt, stream};
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QuerySelect};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use utoipa::ToSchema;

use super::super::page::get_pages::PageInfo;
use super::assessment::{StoredFacts, app_wasm_nodes, assess_boards, current_facts, facts_with};
use super::summary_row::{BoardSummaryMeta, board_summary_meta, persist_board_summary_with};
use flow_like::flow::board::summary::{BoardEntryNode, BoardSummaryMetrics};

#[derive(Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BoardSummary {
    pub id: String,
    pub name: String,
    pub description: String,
    #[schema(value_type = String)]
    pub stage: ExecutionStage,
    #[schema(value_type = String)]
    pub execution_mode: ExecutionMode,
    #[schema(value_type = i32)]
    pub log_level: LogLevel,
    pub version: (u32, u32, u32),
    pub node_count: u32,
    pub connection_count: u32,
    pub variable_count: u32,
    pub layer_count: u32,
    pub comment_count: u32,
    pub pages: Vec<PageInfo>,
    /// Only present when requested with `include=node_types`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_types: Option<Vec<String>>,
    /// Only present when requested with `include=node_types`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<Vec<Object>>)]
    pub entry_nodes: Option<Vec<BoardEntryNode>>,
    /// The board's last modification time. Absent only for summaries cached before it was
    /// recorded; those refresh on the next save.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<Object>)]
    pub updated_at: Option<std::time::SystemTime>,
    /// Only present when requested with `include=metrics`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<Object>)]
    pub metrics: Option<BoardSummaryMetrics>,
    /// Only present when requested with `include=assessment`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assessment: Option<BoardAssessment>,
}

impl BoardSummary {
    /// A summary of a board read from storage, with the counts of its facts.
    pub fn from_board(board: &Board, facts: &FlowFacts, pages: Vec<PageInfo>) -> Self {
        summary_from_meta(
            &board.id,
            board_summary_meta(board, facts.connection_count),
            facts.node_count,
            pages,
            Includes::default(),
        )
    }
}

#[derive(Deserialize, ToSchema, Default)]
pub struct SummariesQuery {
    /// Comma-separated extras. Supported: `node_types` (distinct node type names + entry nodes),
    /// `metrics` (wasm/variable/layer breakdowns), `assessment` (governance grade and findings).
    pub include: Option<String>,
}

impl SummariesQuery {
    fn wants(&self, extra: &str) -> bool {
        self.include
            .as_deref()
            .map(|include| include.split(',').any(|part| part.trim() == extra))
            .unwrap_or(false)
    }
}

#[derive(Clone, Copy, Default)]
struct Includes {
    node_types: bool,
    metrics: bool,
    assessment: bool,
}

fn summary_from_meta(
    board_id: &str,
    meta: BoardSummaryMeta,
    node_count: u32,
    pages: Vec<PageInfo>,
    includes: Includes,
) -> BoardSummary {
    let with_node_types = includes.node_types;
    BoardSummary {
        id: board_id.to_string(),
        name: meta.name,
        description: meta.description,
        stage: meta.stage,
        execution_mode: meta.execution_mode,
        log_level: meta.log_level,
        version: meta.version,
        node_count,
        connection_count: meta.connection_count,
        variable_count: meta.variable_count,
        layer_count: meta.layer_count,
        comment_count: meta.comment_count,
        pages,
        node_types: with_node_types.then_some(meta.node_types).flatten(),
        entry_nodes: with_node_types.then_some(meta.entry_nodes).flatten(),
        updated_at: meta.updated_at,
        metrics: includes.metrics.then_some(meta.metrics).flatten(),
        assessment: None,
    }
}

/// Build a [`BoardSummary`] from a cached row's summary. Returns `None` when the row predates the
/// cached metadata (or, when node types or metrics were requested, predates that field) so the
/// caller can fall back to storage and backfill.
fn summary_from_row(
    board_id: &str,
    node_count: i32,
    summary: Option<serde_json::Value>,
    pages: Vec<PageInfo>,
    includes: Includes,
) -> Option<BoardSummary> {
    let meta: BoardSummaryMeta = serde_json::from_value(summary?).ok()?;
    if includes.node_types && (meta.node_types.is_none() || meta.entry_nodes.is_none()) {
        return None;
    }
    if includes.metrics && meta.metrics.is_none() {
        return None;
    }
    Some(summary_from_meta(
        board_id,
        meta,
        node_count.max(0) as u32,
        pages,
        includes,
    ))
}

async fn stored_facts_rows(
    state: &AppState,
    app_id: &str,
    wanted: bool,
) -> Result<Vec<StoredFacts>, ApiError> {
    if !wanted {
        return Ok(Vec::new());
    }
    Ok(app_board_score::Entity::find()
        .select_only()
        .column(app_board_score::Column::BoardId)
        .column(app_board_score::Column::Facts)
        .column(app_board_score::Column::FactsVersion)
        .filter(app_board_score::Column::AppId.eq(app_id))
        .into_tuple::<(String, Option<serde_json::Value>, Option<i32>)>()
        .all(&state.db)
        .await?
        .into_iter()
        .map(|(board_id, facts, facts_version)| StoredFacts {
            board_id,
            facts,
            facts_version,
        })
        .collect())
}

#[utoipa::path(
    get,
    path = "/apps/{app_id}/board/summaries",
    tag = "boards",
    description = "Get lightweight summaries for all boards including stats and pages. Add `include=node_types` for distinct node types and entry nodes, `include=metrics` for wasm/variable/layer breakdowns, `include=assessment` for each board's governance grade and findings.",
    params(
        ("app_id" = String, Path, description = "Application ID"),
        ("include" = Option<String>, Query, description = "Comma-separated extras: node_types, metrics, assessment")
    ),
    responses(
        (status = 200, description = "Board summaries with stats and pages", body = Vec<BoardSummary>),
        (status = 401, description = "Unauthorized")
    )
)]
#[tracing::instrument(name = "GET /apps/{app_id}/board/summaries", skip(state, user, query))]
pub async fn board_summaries(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(app_id): Path<String>,
    Query(query): Query<SummariesQuery>,
) -> Result<Json<Vec<BoardSummary>>, ApiError> {
    let permission = ensure_permission!(user, &app_id, &state, RolePermissions::ReadBoards);
    let sub = permission.sub()?;
    let includes = Includes {
        node_types: query.wants("node_types"),
        metrics: query.wants("metrics"),
        assessment: query.wants("assessment"),
    };

    let (app, all_pages, summary_rows, facts_rows) = flow_like_types::tokio::join!(
        state.master_app(&sub, &app_id, &state),
        page::Entity::find()
            .filter(page::Column::AppId.eq(&app_id))
            .all(&state.db),
        app_board_score::Entity::find()
            .select_only()
            .column(app_board_score::Column::BoardId)
            .column(app_board_score::Column::NodeCount)
            .column(app_board_score::Column::Summary)
            .filter(app_board_score::Column::AppId.eq(&app_id))
            .into_tuple::<(String, i32, Option<serde_json::Value>)>()
            .all(&state.db),
        stored_facts_rows(&state, &app_id, includes.assessment),
    );
    let app = app?;
    let all_pages: Vec<page::Model> = all_pages?;

    let mut pages_by_board: HashMap<String, Vec<PageInfo>> = HashMap::new();
    for p in &all_pages {
        if let Some(ref board_id) = p.board_id {
            pages_by_board
                .entry(board_id.clone())
                .or_default()
                .push(PageInfo::from_row(&app_id, p));
        }
    }

    // The cached summary rows avoid reading every board from object storage. Rows missing the
    // cached `summary` fall back to storage.
    let mut cached: HashMap<String, (i32, Option<serde_json::Value>)> = summary_rows?
        .into_iter()
        .map(|(board_id, node_count, summary)| (board_id, (node_count, summary)))
        .collect();

    let mut summaries: Vec<Option<BoardSummary>> = vec![None; app.boards.len()];
    let mut missing: Vec<(usize, String, Vec<PageInfo>)> = Vec::new();
    for (index, board_id) in app.boards.iter().enumerate() {
        let pages = pages_by_board.remove(board_id).unwrap_or_default();
        if let Some((node_count, summary)) = cached.remove(board_id)
            && let Some(summary) =
                summary_from_row(board_id, node_count, summary, pages.clone(), includes)
        {
            summaries[index] = Some(summary);
            continue;
        }
        missing.push((index, board_id.clone(), pages));
    }

    // Backwards-compatible fallback: load from storage, extract, and patch the DB so the next
    // request is served from the row. Loads go through the ETag-validated board cache and run a
    // few at a time — an app with many large, never-edited boards must not turn its first
    // summaries request into a serial walk over all of them.
    const FALLBACK_CONCURRENCY: usize = 4;
    let wasm_nodes = if missing.is_empty() {
        Vec::new()
    } else {
        app_wasm_nodes(&state, &app_id).await
    };
    let backfilled: Vec<(usize, BoardSummary, FlowFacts)> = stream::iter(missing)
        .map(|(index, board_id, pages)| {
            let state = &state;
            let app_id = &app_id;
            let wasm_nodes = &wasm_nodes;
            async move {
                let cached = state
                    .master_board_shared(app_id, &board_id, state, None)
                    .await
                    .ok()?;
                let board = &cached.board;
                let facts = facts_with(state, wasm_nodes, board);
                let meta = board_summary_meta(board, facts.connection_count);
                if let Err(err) = persist_board_summary_with(&state.db, app_id, board, &facts).await
                {
                    tracing::warn!(
                        "failed to backfill board summary for {app_id}/{board_id}: {err:?}"
                    );
                }
                let summary = summary_from_meta(&board.id, meta, facts.node_count, pages, includes);
                Some((index, summary, facts))
            }
        })
        .buffer_unordered(FALLBACK_CONCURRENCY)
        .filter_map(|backfilled| async move { backfilled })
        .collect()
        .await;

    let mut fresh_facts: HashMap<String, FlowFacts> = HashMap::new();
    for (index, summary, facts) in backfilled {
        fresh_facts.insert(summary.id.clone(), facts);
        summaries[index] = Some(summary);
    }

    let mut summaries: Vec<BoardSummary> = summaries.into_iter().flatten().collect();
    if includes.assessment {
        let served: HashSet<&str> = summaries
            .iter()
            .map(|summary| summary.id.as_str())
            .collect();
        let stored: Vec<StoredFacts> = facts_rows?
            .into_iter()
            .filter(|row| {
                !fresh_facts.contains_key(&row.board_id) && served.contains(row.board_id.as_str())
            })
            .collect();
        let mut facts = current_facts(&state, &app_id, stored).await;
        facts.extend(fresh_facts);
        let mut assessments = assess_boards(&state, &app_id, &facts).await?;
        for summary in &mut summaries {
            summary.assessment = assessments.remove(&summary.id);
        }
    }

    Ok(Json(summaries))
}
