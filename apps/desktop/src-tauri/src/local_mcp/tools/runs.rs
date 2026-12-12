use super::{
    AppTarget, Ctx, Effect, Tool, app_object, err, limit, native, object, optional_string,
    optional_u64, required, segment, to_json, tool,
};
use crate::functions::flow::run;
use reqwest::Method;
use serde_json::{Value, json};
use std::collections::HashSet;

const MAX_RUNS: usize = 100;

async fn execute_event(ctx: Ctx, args: Value) -> Result<Value, String> {
    native(&ctx, "execute_event", &args).await
}

async fn execute_node(ctx: Ctx, args: Value) -> Result<Value, String> {
    native(&ctx, "execute_node", &args).await
}

async fn run_board_tests(ctx: Ctx, args: Value) -> Result<Value, String> {
    native(&ctx, "run_board_tests", &args).await
}

async fn get_run_logs(ctx: Ctx, args: Value) -> Result<Value, String> {
    native(&ctx, "query_execution_logs", &args).await
}

fn without_payload(mut run: Value) -> Value {
    if let Some(run) = run.as_object_mut() {
        run.remove("payload");
    }
    run
}

fn remote_query(args: &Value, count: usize, offset: usize) -> String {
    let mut query = vec![format!("limit={count}"), format!("offset={offset}")];
    if let Some(node_id) = optional_string(args, "node_id") {
        query.push(format!("node_id={}", segment(&node_id)));
    }
    for key in ["from", "to"] {
        if let Some(value) = optional_u64(args, key) {
            query.push(format!("{key}={value}"));
        }
    }
    query.join("&")
}

async fn list_runs(ctx: Ctx, args: Value) -> Result<Value, String> {
    let target = AppTarget::resolve(&ctx, &args).await?;
    let board_id = required(&args, "board_id", "boardId")?;
    let count = limit(&args, "limit", "limit", 20, MAX_RUNS);
    let offset = optional_u64(&args, "offset").unwrap_or(0) as usize;
    let mut runs = to_json(
        run::list_runs(
            target.app(),
            target.app_id.clone(),
            board_id.clone(),
            optional_string(&args, "node_id"),
            optional_u64(&args, "from"),
            optional_u64(&args, "to"),
            None,
            Some(count),
            Some(offset),
            None,
            Some(true),
        )
        .await
        .map_err(err)?,
    )?
    .as_array()
    .cloned()
    .unwrap_or_default();
    for run in &mut runs {
        run["is_remote"] = json!(false);
    }
    if !target.local {
        let path = format!(
            "/board/{}/runs?{}",
            segment(&board_id),
            remote_query(&args, count, offset)
        );
        let remote = target.hub(Method::GET, &path, None).await?;
        let known = runs
            .iter()
            .filter_map(|run| run["run_id"].as_str().map(str::to_owned))
            .collect::<HashSet<_>>();
        for mut run in remote.as_array().cloned().unwrap_or_default() {
            if run["run_id"].as_str().is_some_and(|id| !known.contains(id)) {
                run["is_remote"] = json!(true);
                runs.push(run);
            }
        }
        runs.sort_by_key(|run| std::cmp::Reverse(run["start"].as_u64().unwrap_or(0)));
        runs.truncate(count);
    }
    let runs = runs.into_iter().map(without_payload).collect::<Vec<_>>();
    Ok(json!({"app_id": target.app_id, "board_id": board_id, "runs": runs}))
}

async fn cancel_run(ctx: Ctx, args: Value) -> Result<Value, String> {
    let run_id = required(&args, "run_id", "runId")?;
    run::cancel_execution(ctx.app.clone(), run_id.clone())
        .await
        .map_err(|error| format!("Could not cancel run '{run_id}': {error}"))?;
    Ok(
        json!({"status": "ok", "run_id": run_id, "note": "Cancellation requested for a run on this device. Runs executed on the hub are not affected."}),
    )
}

pub(super) fn tools() -> Vec<Tool> {
    vec![
        tool(
            "execute_event",
            Effect::Write,
            "Run a saved event with an optional JSON payload and wait for it to finish. Returns the run id, outputs, final status and a bounded tail of live logs; the event may have side effects. Use get_run_logs for the full log.",
            app_object(
                json!({
                    "event_id": {"type": "string"},
                    "payload": {"type": "object", "description": "Input for the event's entry node. Optional for events without inputs."},
                    "stream_state": {"type": "boolean", "description": "Collect live state and log events while running. Default true."},
                }),
                &["event_id"],
            ),
            execute_event,
        ),
        tool(
            "execute_node",
            Effect::Write,
            "Run a saved board starting at one node and following its connected downstream graph. Returns the run id, outputs, final status and a bounded tail of live logs. The board must already be saved.",
            app_object(
                json!({
                    "board_id": {"type": "string"},
                    "node_id": {"type": "string", "description": "Entry node of the run."},
                    "payload": {"type": "object", "description": "Optional input for the node."},
                    "stream_state": {"type": "boolean", "description": "Collect live state and log events while running. Default true."},
                }),
                &["board_id", "node_id"],
            ),
            execute_node,
        ),
        tool(
            "run_board_tests",
            Effect::Write,
            "Run the test events of a saved board (simple events whose name starts with test) and return a pass or fail verdict per test with assertion counts and error logs. Tests share live app state; at most 20 run per call.",
            app_object(
                json!({
                    "board_id": {"type": "string"},
                    "filter": {"type": "string", "description": "Only run tests whose name contains this text."},
                    "max_tests": {"type": "integer", "minimum": 1, "maximum": 20},
                }),
                &["board_id"],
            ),
            run_board_tests,
        ),
        tool(
            "list_runs",
            Effect::Read,
            "List recent runs of a board, newest first, with run id, event, status, start and end time. Covers runs on this device and, for online apps, runs on the hub (is_remote true).",
            app_object(
                json!({
                    "board_id": {"type": "string"},
                    "node_id": {"type": "string", "description": "Only runs started at this node."},
                    "from": {"type": "integer", "description": "Earliest start time, microseconds since the epoch."},
                    "to": {"type": "integer", "description": "Latest start time, microseconds since the epoch."},
                    "limit": {"type": "integer", "minimum": 1, "maximum": MAX_RUNS, "description": "Default 20."},
                    "offset": {"type": "integer", "minimum": 0},
                }),
                &["board_id"],
            ),
            list_runs,
        ),
        tool(
            "get_run_logs",
            Effect::Read,
            "Read the persisted logs of one run, with the run's per-level counts and whether more pages exist. Filter by level, node or message and page with limit and offset.",
            app_object(
                json!({
                    "board_id": {"type": "string"},
                    "run_id": {"type": "string", "description": "Run id from execute_event, execute_node or list_runs."},
                    "filter": {"type": "string", "description": "SQL-like filter, for example log_level >= 3 or node_id = '<id>'."},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 100, "description": "Default and maximum 100."},
                    "offset": {"type": "integer", "minimum": 0},
                    "run_metadata": {"type": "object", "description": "A run entry from list_runs; skips the lookup."},
                }),
                &["board_id", "run_id"],
            ),
            get_run_logs,
        )
        .large(),
        tool(
            "cancel_run",
            Effect::Write,
            "Cancel a running execution started on this device.",
            object(json!({"run_id": {"type": "string"}}), &["run_id"]),
            cancel_run,
        ),
    ]
}
