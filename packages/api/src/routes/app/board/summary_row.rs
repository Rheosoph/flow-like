//! The per-board `AppBoardScore` row: cached summary metadata and the board's governance facts.

use flow_like::flow::assessment::FlowFacts;
use flow_like::flow::board::{
    Board, ExecutionMode, ExecutionStage,
    summary::{BoardEntryNode, BoardSummaryMetrics},
};
use flow_like::flow::execution::LogLevel;
use sea_orm::{
    ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, FromJsonQueryResult, QueryFilter,
    sea_query::OnConflict,
};
use serde::{Deserialize, Serialize};

use crate::entity::app_board_score;

/// Cached, lightweight board summary metadata persisted alongside the facts so
/// board summaries can be served without reading every board from object storage.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, FromJsonQueryResult)]
#[serde(rename_all = "camelCase")]
pub struct BoardSummaryMeta {
    pub name: String,
    pub description: String,
    pub stage: ExecutionStage,
    pub execution_mode: ExecutionMode,
    pub log_level: LogLevel,
    pub version: (u32, u32, u32),
    pub connection_count: u32,
    pub variable_count: u32,
    pub layer_count: u32,
    pub comment_count: u32,
    /// Distinct node type names on the board, sorted. `None` on rows persisted before this
    /// field existed; the summaries fallback path backfills it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_types: Option<Vec<String>>,
    /// Nodes flagged as entry points (`start == true`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry_nodes: Option<Vec<BoardEntryNode>>,
    /// The board's `updated_at` when this summary was computed. Lets a client with a local copy
    /// decide whether to pull the board at all. `None` on rows persisted before this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<std::time::SystemTime>,
    /// Overview metrics (wasm usage, variable/layer breakdowns, total node count). `None` on
    /// rows persisted before this field; the summaries fallback path backfills it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metrics: Option<BoardSummaryMetrics>,
}

/// Build the cached summary metadata for a board. `connection_count` comes from the board's
/// [`FlowFacts`] so connections are not counted twice.
pub fn board_summary_meta(board: &Board, connection_count: u32) -> BoardSummaryMeta {
    let node_types = board.summary_node_types();
    let entry_nodes = board.summary_entry_nodes();
    BoardSummaryMeta {
        name: board.name.clone(),
        description: board.description.clone(),
        stage: board.stage.clone(),
        execution_mode: board.execution_mode.clone(),
        log_level: board.log_level,
        version: board.version,
        connection_count,
        variable_count: board.variables.len() as u32,
        layer_count: board.layers.len() as u32,
        comment_count: board.comments.len() as u32,
        node_types: Some(node_types),
        entry_nodes: Some(entry_nodes),
        updated_at: Some(board.updated_at),
        metrics: Some(board.summary_metrics()),
    }
}

/// Persist a mutated floating board the way every graph-changing API path must: write the
/// object, refresh its summary row, and pin the in-memory board to the new ETag.
///
/// The summary row is what `/board/summaries` serves without touching storage, so it is only
/// as fresh as the last writer that refreshed it — every path that changes nodes, variables,
/// layers or comments has to go through here. The upsert overlaps the object put (both take
/// `&board`), so an edit pays for the slower of the two rather than their sum. A summary
/// failure is logged, never surfaced: the board write is the source of truth and the next
/// summaries request backfills a missing row.
///
/// Returns the store's answer and the stored bytes once the object write succeeded; the caller
/// decides whether the board is still needed afterwards, so seeding is the caller's line.
pub async fn save_board_and_refresh_summary(
    state: &crate::state::AppState,
    app_id: &str,
    board: &Board,
) -> flow_like_types::Result<flow_like::flow::board::SavedBoard> {
    // Reject an unsupported edit before either the board or its summary changes.
    board.ensure_supported_format()?;
    let (saved, summary) = flow_like_types::tokio::join!(
        board.save_with_source(None),
        persist_board_summary(state, app_id, board)
    );
    if let Err(err) = summary {
        tracing::warn!(
            "failed to refresh board summary for {app_id}/{}: {err:?}",
            board.id
        );
    }
    saved
}

/// Extract the board's facts with the app's catalog and upsert its summary row.
///
/// Runs inline (awaited) so it completes within the request — safe under
/// serverless runtimes (e.g. Lambda) where detached background tasks are frozen.
pub async fn persist_board_summary(
    state: &crate::state::AppState,
    app_id: &str,
    board: &Board,
) -> flow_like_types::Result<FlowFacts> {
    let facts = super::assessment::extract_board_facts(state, app_id, board).await;
    persist_board_summary_with(&state.db, app_id, board, &facts).await?;
    Ok(facts)
}

/// Upsert the [`app_board_score`] row for a board whose facts are already extracted.
pub async fn persist_board_summary_with<C: ConnectionTrait>(
    db: &C,
    app_id: &str,
    board: &Board,
    facts: &FlowFacts,
) -> flow_like_types::Result<()> {
    let now = chrono::Utc::now().fixed_offset();
    let summary = serde_json::to_value(board_summary_meta(board, facts.connection_count))?;
    let facts_json = serde_json::to_value(facts)?;

    let active = app_board_score::ActiveModel {
        id: Set(flow_like_types::create_id()),
        app_id: Set(app_id.to_string()),
        board_id: Set(board.id.clone()),
        security: Set(None),
        privacy: Set(None),
        performance: Set(None),
        governance: Set(None),
        reliability: Set(None),
        cost: Set(None),
        worst_score: Set(None),
        node_count: Set(facts.node_count as i32),
        scored_node_count: Set(0),
        connection_count: Set(facts.connection_count as i32),
        flagged_patterns: Set(None),
        summary: Set(Some(summary)),
        facts: Set(Some(facts_json)),
        facts_version: Set(Some(facts.version as i32)),
        computed_at: Set(now),
        updated_at: Set(now),
    };

    app_board_score::Entity::insert(active)
        .on_conflict(
            OnConflict::columns([
                app_board_score::Column::AppId,
                app_board_score::Column::BoardId,
            ])
            .update_columns([
                app_board_score::Column::Security,
                app_board_score::Column::Privacy,
                app_board_score::Column::Performance,
                app_board_score::Column::Governance,
                app_board_score::Column::Reliability,
                app_board_score::Column::Cost,
                app_board_score::Column::WorstScore,
                app_board_score::Column::NodeCount,
                app_board_score::Column::ScoredNodeCount,
                app_board_score::Column::ConnectionCount,
                app_board_score::Column::FlaggedPatterns,
                app_board_score::Column::Summary,
                app_board_score::Column::Facts,
                app_board_score::Column::FactsVersion,
                app_board_score::Column::ComputedAt,
                app_board_score::Column::UpdatedAt,
            ])
            .to_owned(),
        )
        .exec_without_returning(db)
        .await?;

    Ok(())
}

/// Remove the summary row of a board (e.g. on board delete).
pub async fn delete_board_summary<C: ConnectionTrait>(
    db: &C,
    app_id: &str,
    board_id: &str,
) -> flow_like_types::Result<()> {
    app_board_score::Entity::delete_many()
        .filter(app_board_score::Column::AppId.eq(app_id))
        .filter(app_board_score::Column::BoardId.eq(board_id))
        .exec(db)
        .await?;
    Ok(())
}
