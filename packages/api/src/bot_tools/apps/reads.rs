//! How many calls into one app a hosted turn runs side by side. Only a call whose run changes
//! nothing outside itself qualifies, and never more of them than the app's payer may run at once,
//! less one run kept free for everything else the payer runs.

use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

use futures::{
    FutureExt,
    future::{BoxFuture, Shared},
};
use serde_json::Value;

use super::{AppTools, CALL_APP_EVENT, failed, is_mcp, text};
use crate::{
    error::ApiError,
    execution::variant::invoke_targets,
    quota::{enforcing, payer_plan, resolve_payer},
    routes::{
        app::board::assessment::{app_wasm_nodes, entry_effects_with},
        inbound::bot_mcp_tool_start,
    },
};
use flow_like::flow::{board::Board, node::Node};

/// The most calls into one app that run at once.
const MOST_SIDE_BY_SIDE: usize = 4;
/// How long a width holds. The bot can change a board during its turn, and each round's warm-up
/// works the width out again while the model writes.
const FRESH_FOR: Duration = Duration::from_secs(20);

/// One call's width, shared by the warm-up and the round that asks for it.
pub(super) type Width = Shared<BoxFuture<'static, usize>>;
/// The turn's widths by event and MCP tool, with when each was asked for.
pub(super) type Widths = parking_lot::Mutex<HashMap<String, (Instant, Width)>>;

impl AppTools {
    /// How many calls like this one may run side by side in its app: 1 for anything but an app
    /// event whose every run target only reads. Kept per event and MCP tool for [`FRESH_FOR`].
    pub(crate) fn side_by_side_reads(self: &Arc<Self>, tool: &str, args: &Value) -> Width {
        let target = (tool == CALL_APP_EVENT)
            .then(|| Some((self.app_id(args).ok()?, text(args, "event_id")?)))
            .flatten();
        let Some((app_id, event_id)) = target else {
            return futures::future::ready(1).boxed().shared();
        };
        let mcp_tool = text(args, "mcp_tool").map(str::to_string);
        let key = format!(
            "{app_id}\n{event_id}\n{}",
            mcp_tool.as_deref().unwrap_or_default()
        );
        let mut widths = self.widths.lock();
        if let Some((found_at, width)) = widths.get(&key)
            && found_at.elapsed() < FRESH_FOR
        {
            return width.clone();
        }
        let tools = Arc::downgrade(self);
        let (app_id, event_id) = (app_id.to_string(), event_id.to_string());
        let width = async move {
            match tools.upgrade() {
                Some(tools) => tools.width(&app_id, &event_id, mcp_tool.as_deref()).await,
                None => 1,
            }
        }
        .boxed()
        .shared();
        widths.insert(key, (Instant::now(), width.clone()));
        width
    }

    async fn width(&self, app_id: &str, event_id: &str, mcp_tool: Option<&str>) -> usize {
        match self.reads_only(app_id, event_id, mcp_tool).await {
            Ok(true) => self.payer_width(app_id).await,
            Ok(false) => 1,
            Err(error) => {
                tracing::debug!(app_id, event_id, %error, "App call runs alone: its effects are unknown");
                1
            }
        }
    }

    /// Whether every run a bot's call of this event can start only reads.
    async fn reads_only(
        &self,
        app_id: &str,
        event_id: &str,
        mcp_tool: Option<&str>,
    ) -> Result<bool, String> {
        let event = self.event(app_id, event_id).await?;
        if !event.active || event.event_type == "simple_chat" {
            return Ok(false);
        }
        let wasm_nodes = app_wasm_nodes(&self.state, app_id).await;
        if is_mcp(&event) {
            let Some(tool) = mcp_tool else {
                return Ok(false);
            };
            let row = self.event_row(app_id, &event).await?;
            return Ok(
                match bot_mcp_tool_start(&self.state, &row, tool)
                    .await
                    .map_err(failed)?
                {
                    Some((cached, node_id)) => self.reads(&wasm_nodes, &cached.board, &node_id),
                    None => false,
                },
            );
        }
        for target in invoke_targets(&event) {
            let cached = self
                .state
                .master_board_shared(app_id, &target.board_id, &self.state, target.board_version)
                .await
                .map_err(|error| {
                    format!("board '{}' could not be read: {error}", target.board_id)
                })?;
            if !self.reads(&wasm_nodes, &cached.board, &target.node_id) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn reads(&self, wasm_nodes: &[Node], board: &Board, entry: &str) -> bool {
        entry_effects_with(&self.state, wasm_nodes, board, entry)
            .is_some_and(|found| found.reads_only())
    }

    async fn payer_width(&self, app_id: &str) -> usize {
        if !enforcing() {
            return MOST_SIDE_BY_SIDE;
        }
        let limit = async {
            let payer = resolve_payer(&self.state, None, Some(app_id)).await?;
            let (_, tier) = payer_plan(&self.state, &payer).await?;
            Ok::<_, ApiError>(tier.max_concurrent_executions)
        }
        .await;
        match limit {
            Ok(limit) => width_within(limit),
            Err(error) => {
                tracing::debug!(app_id, %error, "App calls run alone: the payer's run limit is unknown");
                1
            }
        }
    }
}

/// Side-by-side calls under a limit of `limit` concurrent runs; negative means none.
fn width_within(limit: i32) -> usize {
    match usize::try_from(limit) {
        Ok(limit) => limit.saturating_sub(1).clamp(1, MOST_SIDE_BY_SIDE),
        Err(_) => MOST_SIDE_BY_SIDE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_run_stays_free_and_no_limit_means_the_most() {
        assert_eq!(width_within(0), 1);
        assert_eq!(width_within(1), 1);
        assert_eq!(width_within(2), 1);
        assert_eq!(width_within(3), 2);
        assert_eq!(width_within(5), 4);
        assert_eq!(width_within(50), MOST_SIDE_BY_SIDE);
        assert_eq!(width_within(-1), MOST_SIDE_BY_SIDE);
    }
}
