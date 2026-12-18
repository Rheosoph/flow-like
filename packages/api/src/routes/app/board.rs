pub mod apply_flowscript;
pub mod assessment;
pub mod board_cleanup;
pub mod capabilities;
pub mod delete_board;
pub mod element_demand;
pub mod execute_commands;
pub mod flow_ir_commit;
pub mod format_flowscript;
pub mod get_board;
pub mod get_board_variables;
pub mod get_board_version_infos;
pub mod get_board_versions;
pub mod get_boards;
pub mod get_execution_elements;
pub mod get_flowscript;
pub mod get_run_payload;
pub mod get_runs;
pub mod invoke_board;
pub mod invoke_board_async;
pub mod prerun_board;
pub mod query_logs;
pub mod realtime;
pub mod render_flowscript;
pub mod report_run;
pub mod run_logs;
pub mod sealed_commands;
pub mod secrets;
pub mod sink_rebind;
pub mod summaries;
pub mod summary_row;
pub mod sync_board;
pub mod undo_redo_board;
pub mod upload_run_logs;
pub mod upsert_board;
pub mod version_board;
pub mod version_current;
pub mod workspace;

use axum::{
    Router,
    extract::DefaultBodyLimit,
    routing::{get, patch, post, put},
};

use crate::{error::ApiError, middleware::jwt::AppUser, state::AppState};

/// Board command batches (bulk FlowScript applies, large undo/redo stacks) can
/// exceed axum's 2MB default body limit. Clients cap their payloads well below
/// this value and fail fast instead of hitting a raw 413.
const BOARD_COMMAND_BODY_LIMIT_BYTES: usize = 16 * 1024 * 1024;

/// A whole board uploaded in one PUT (an offline app going online, an app moved between
/// hubs) can be far larger than any command batch: boards that grew by commands reach
/// 50 MB of JSON.
const BOARD_UPLOAD_BODY_LIMIT_BYTES: usize = 64 * 1024 * 1024;

/// A local run uploads all of its logs (at most 10,000 messages) in one request.
const RUN_LOGS_BODY_LIMIT_BYTES: usize = 4 * 1024 * 1024;

/// Board invocation, prerun, and realtime access all take an arbitrary board
/// id and either execute it or disclose its full definition. Human/API
/// principals keep the existing permission checks in the handlers. Connected
/// apps must never use these generic board surfaces because they would let a
/// connected app choose arbitrary board/node IDs; they have to enter through a
/// callable event or the proxy instead.
pub(crate) fn ensure_connected_app_board_invoke_denied(user: &AppUser) -> Result<(), ApiError> {
    if user.is_connected_app() {
        return Err(ApiError::forbidden(
            "Connected apps must reach workflows through an event endpoint or proxy, not the generic board surface",
        ));
    }
    Ok(())
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/capabilities", get(capabilities::capabilities))
        .route("/", get(get_boards::get_boards))
        .route("/summaries", get(summaries::board_summaries))
        .route("/variables", get(get_board_variables::get_board_variables))
        .route(
            "/{board_id}",
            get(get_board::get_board)
                .post(execute_commands::execute_commands)
                .patch(version_board::version_board)
                .delete(delete_board::delete_board)
                .layer(DefaultBodyLimit::max(BOARD_COMMAND_BODY_LIMIT_BYTES))
                .merge(
                    put(upsert_board::upsert_board)
                        .layer(DefaultBodyLimit::max(BOARD_UPLOAD_BODY_LIMIT_BYTES)),
                ),
        )
        .route("/{board_id}/sync", post(sync_board::sync_board))
        .route(
            "/{board_id}/assessment",
            get(assessment::get_board_assessment),
        )
        .route(
            "/{board_id}/version",
            get(get_board_versions::get_board_versions),
        )
        .route(
            "/{board_id}/version/info",
            get(get_board_version_infos::get_board_version_infos),
        )
        .route(
            "/{board_id}/version/current",
            get(version_current::get_version_current)
                .post(version_current::publish_version_current),
        )
        .route(
            "/{board_id}/flowscript",
            get(get_flowscript::get_flowscript),
        )
        .route(
            "/{board_id}/flowscript/render",
            post(render_flowscript::render_flowscript)
                .layer(DefaultBodyLimit::max(BOARD_COMMAND_BODY_LIMIT_BYTES)),
        )
        .route(
            "/{board_id}/flowscript/apply",
            post(apply_flowscript::apply_flowscript)
                .layer(DefaultBodyLimit::max(BOARD_COMMAND_BODY_LIMIT_BYTES)),
        )
        .route(
            "/{board_id}/flowscript/format",
            post(format_flowscript::format_flowscript)
                .layer(DefaultBodyLimit::max(BOARD_COMMAND_BODY_LIMIT_BYTES)),
        )
        .route(
            "/{board_id}/flow-ir-commit/disposition",
            post(flow_ir_commit::flow_ir_commit_disposition),
        )
        .route(
            "/{board_id}/flow-ir-commit/apply",
            post(flow_ir_commit::apply_flow_ir_commit),
        )
        .route(
            "/{board_id}/realtime",
            get(realtime::jwks).post(realtime::access),
        )
        .route("/{board_id}/runs", get(get_runs::get_runs))
        .route("/{board_id}/runs/report", post(report_run::report_run))
        .route(
            "/{board_id}/runs/{run_id}/logs",
            post(upload_run_logs::upload_run_logs)
                .layer(DefaultBodyLimit::max(RUN_LOGS_BODY_LIMIT_BYTES)),
        )
        .route(
            "/{board_id}/runs/{run_id}/payload",
            get(get_run_payload::get_run_payload),
        )
        .route("/{board_id}/logs", get(query_logs::query_logs))
        .route("/{board_id}/logs/query", post(run_logs::query_run_logs))
        .route("/{board_id}/logs/count", post(run_logs::count_run_logs))
        .route(
            "/{board_id}/logs/summary",
            get(run_logs::get_run_log_summary),
        )
        .route(
            "/{board_id}/elements",
            get(get_execution_elements::get_execution_elements),
        )
        .route(
            "/{board_id}/element-demand",
            get(element_demand::get_element_demand),
        )
        .route("/{board_id}/prerun", get(prerun_board::prerun_board))
        .route(
            "/{board_id}/undo",
            patch(undo_redo_board::undo_board)
                .layer(DefaultBodyLimit::max(BOARD_COMMAND_BODY_LIMIT_BYTES)),
        )
        .route(
            "/{board_id}/redo",
            patch(undo_redo_board::redo_board)
                .layer(DefaultBodyLimit::max(BOARD_COMMAND_BODY_LIMIT_BYTES)),
        )
        .route("/{board_id}/invoke", post(invoke_board::invoke_board))
        .route(
            "/{board_id}/invoke/async",
            post(invoke_board_async::invoke_board_async),
        )
        .route("/{board_id}/workspace", get(workspace::workspace))
        .route_layer(axum::middleware::from_fn(
            capabilities::negotiate_board_format,
        ))
}

#[cfg(test)]
mod tests {
    use super::ensure_connected_app_board_invoke_denied;
    use crate::middleware::jwt::{AppUser, ConnectedAppUser};
    use std::path::{Path, PathBuf};

    /// The save every graph-changing board route persists through.
    const GRAPH_SAVE: &str = "save_board_and_refresh_summary(";
    /// Canonical writes: every one of these replaces the whole board (or app manifest) object, so
    /// a stale writer overwrites, never merges.
    const CANONICAL_WRITES: [&str; 5] = [
        ".save(None).await",
        GRAPH_SAVE,
        "app.save().await",
        ".create_version_returning_published(",
        ".publish_if_changed(",
    ];
    /// Helpers that legitimately write without holding a guard: the rollback path only runs after
    /// this request's own guarded save already failed.
    const UNGUARDED_WRITERS: [&str; 1] = ["async fn restore_persisted_snapshot"];

    fn source_files(relative: &str) -> Vec<PathBuf> {
        fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
            for entry in std::fs::read_dir(dir).expect("readable source directory") {
                let path = entry.expect("readable dir entry").path();
                if path.is_dir() {
                    walk(&path, out);
                } else if path.extension().is_some_and(|ext| ext == "rs") {
                    out.push(path);
                }
            }
        }
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join(relative);
        let mut files = Vec::new();
        walk(&root, &mut files);
        files.sort();
        files
    }

    fn guarded_sources() -> Vec<(PathBuf, String)> {
        let mut sources = source_files("src/routes/app/board")
            .into_iter()
            .chain(source_files("src/routes/app/page"))
            .map(|path| {
                let source = std::fs::read_to_string(&path).expect("readable source file");
                // A file's own tests name the writes they assert on without making them.
                let body = source
                    .split("\n#[cfg(test)]\nmod tests")
                    .next()
                    .unwrap_or_default()
                    .to_owned();
                (path, body)
            })
            .filter(|(_, body)| {
                body.contains("state.board_mutation_guard(")
                    || body.contains("page_id_mutation_guard(")
            })
            .collect::<Vec<_>>();
        sources.retain(|(path, _)| !path.ends_with("page.rs"));
        assert!(
            sources.len() >= 8,
            "guarded handler discovery found only {} files",
            sources.len()
        );
        sources
    }

    fn starts_item(line: &str) -> bool {
        line.starts_with("async fn ") || line.starts_with("pub") || line.starts_with("fn ")
    }

    /// The top-level items of a source body, each starting at its declaration line.
    fn items(body: &str) -> Vec<String> {
        let mut items = vec![String::new()];
        for line in body.lines() {
            if starts_item(line) {
                items.push(String::new());
            }
            let item = items.last_mut().expect("an item");
            item.push_str(line);
            item.push('\n');
        }
        items
    }

    /// A write that pins the board cache also persists what the first Page requests of the new
    /// revision read (snapshot, prerun authority, contract facts). Without it each of them
    /// hydrates the whole board on whichever cold instance it reaches.
    #[test]
    fn every_seeded_board_revision_prewarms_its_page_contract() {
        let mut seeds = 0;
        for path in source_files("src/routes/app/board")
            .into_iter()
            .chain(source_files("src/routes/app/page"))
        {
            let source = std::fs::read_to_string(&path).expect("readable source file");
            let body = source
                .split("\n#[cfg(test)]\nmod tests")
                .next()
                .unwrap_or_default()
                .to_owned();
            for item in items(&body) {
                for (seed, _) in item.match_indices("seed_board_cache(") {
                    seeds += 1;
                    assert!(
                        item[seed..].contains("prewarm_draft_revision("),
                        "{} pins the board cache without prewarming the revision's Page contract",
                        path.display()
                    );
                }
            }
        }
        assert!(seeds >= 4, "found only {seeds} board cache seeds");
    }

    /// H6: the heartbeat detected a lapsed lease and only logged it. Without an `ensure_held()`
    /// immediately before each canonical write, two replicas both complete their full-object PUT
    /// and the later one silently erases the earlier one's edits.
    #[test]
    fn every_guarded_canonical_write_revalidates_the_lease() {
        for (path, body) in guarded_sources() {
            let lines = body.lines().collect::<Vec<_>>();
            let mut current_fn_is_unguarded = false;
            for (index, line) in lines.iter().enumerate() {
                if starts_item(line) {
                    current_fn_is_unguarded =
                        UNGUARDED_WRITERS.iter().any(|marker| line.contains(marker));
                }
                if current_fn_is_unguarded {
                    continue;
                }
                if !CANONICAL_WRITES.iter().any(|write| line.contains(write)) {
                    continue;
                }
                let window = lines[index.saturating_sub(6)..=index].join("\n");
                assert!(
                    window.contains("ensure_held()"),
                    "{}:{} writes the canonical object without revalidating the mutation lease:\n{window}",
                    path.display(),
                    index + 1
                );
            }
        }
    }

    /// M5: a guarded route answers 423 BOARD_LOCKED, not a 409 that is byte-identical to an OCC
    /// conflict; the generated SDKs only learn that from the utoipa annotation. A read takes no
    /// lease, so a `get` beside a guarded write documents none.
    #[test]
    fn every_guarded_route_documents_the_locked_status() {
        for (path, body) in guarded_sources() {
            if !body.contains("#[utoipa::path(") {
                continue;
            }
            let documented = body.matches("status = 423").count();
            let handlers = body
                .split("#[utoipa::path(")
                .skip(1)
                .filter(|annotation| !annotation.trim_start().starts_with("get,"))
                .count();
            assert_eq!(
                documented,
                handlers,
                "{} documents 423 BOARD_LOCKED on {documented} of {handlers} guarded routes",
                path.display()
            );
        }
    }

    /// D2: a person's graph edit changes what every sink that runs the board at latest runs, so
    /// each graph save is preceded and followed by `rebind_latest_sinks` in the same function.
    #[test]
    fn every_graph_save_rebinds_the_sinks_that_run_the_board_at_latest() {
        let mut saves = 0;
        for (path, body) in guarded_sources() {
            for item in items(&body) {
                for (save, _) in item.match_indices(GRAPH_SAVE) {
                    saves += 1;
                    for (side, rebinds) in [
                        ("before", item[..save].contains("rebind_latest_sinks(")),
                        ("after", item[save..].contains("rebind_latest_sinks(")),
                    ] {
                        assert!(
                            rebinds,
                            "{}: `{}` saves a graph edit without rebinding the sinks that run the board at latest {side} it",
                            path.display(),
                            item.lines().next().unwrap_or_default()
                        );
                    }
                }
            }
        }
        assert!(saves >= 5, "graph save discovery found only {saves} saves");
    }

    #[test]
    fn connected_apps_cannot_invoke_arbitrary_boards_directly() {
        let connected = AppUser::ConnectedApp(ConnectedAppUser {
            bot: None,
            sub: Some("user".to_string()),
            origin_app_id: "source".to_string(),
            target_app_id: "target".to_string(),
            app_chain: vec!["source".to_string()],
            technical_user_id: None,
            run_id: None,
            correlation: None,
        });

        assert!(ensure_connected_app_board_invoke_denied(&connected).is_err());
        assert!(ensure_connected_app_board_invoke_denied(&AppUser::Unauthorized).is_ok());
    }
}
