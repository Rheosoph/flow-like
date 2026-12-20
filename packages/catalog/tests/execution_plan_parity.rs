//! The compiled execution plan must describe the graph the interpreter builds for a run: for
//! every board in the fixture corpus, `ExecutionPlan::verify` finds no difference in pure
//! parents, pure programs, read chains or execution targets.

mod flowscript_support;

use flow_like::flow::{
    ast::apply_flowscript_to_board,
    board::Board,
    compiled::{CompiledRunTemplate, ExecutionPlan},
};
use flow_like::state::{FlowLikeState, FlowNodeRegistryInner};
use flow_like_storage::Path;
use flowscript_support::{
    CATALOG, ast_fixture_dir, catalog_state, collect_files, load_board_fixture,
};
use std::{path::PathBuf, sync::Arc};

const MIN_VERIFIED_BOARDS: usize = 60;

fn flowscript_fixtures() -> Vec<PathBuf> {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut paths = Vec::new();
    collect_files(&ast_fixture_dir(), "flow", &mut paths);
    collect_files(&manifest.join("tests/fixtures"), "flowscript", &mut paths);
    collect_files(
        &manifest.join("benches/fixtures/runtime_p0"),
        "flowscript",
        &mut paths,
    );
    paths.sort();
    paths
}

async fn apply_fixture(path: &PathBuf, state: Arc<FlowLikeState>) -> Result<Board, String> {
    let source = std::fs::read_to_string(path)
        .map_err(|error| format!("read: {error}"))?
        .replace("__N__", "8");
    let mut board = Board::new_detached(Some("execution-plan-parity".into()), Path::default());
    apply_flowscript_to_board(&mut board, &source, &CATALOG.nodes, state, None, false)
        .await
        .map_err(|error| format!("apply: {error:?}"))?;
    Ok(board)
}

/// What the verified boards exercised, so a corpus that lost its relays or fan-out fails
/// instead of comparing empty against empty.
#[derive(Default, Debug)]
struct Coverage {
    pure_steps: usize,
    relay_reads: usize,
    relay_targets: usize,
    fan_out_nodes: usize,
}

#[derive(Default)]
struct Tally {
    boards: usize,
    nodes: usize,
    coverage: Coverage,
    skipped: Vec<String>,
    differences: Vec<String>,
}

impl Tally {
    fn check(&mut self, name: &str, board: Board, registry: &FlowNodeRegistryInner) {
        let template = match CompiledRunTemplate::from_board(Arc::new(board), registry) {
            Ok(template) => template,
            Err(error) => {
                self.skipped.push(format!("{name}: template: {error}"));
                return;
            }
        };
        let plan = ExecutionPlan::compile(&template);
        self.boards += 1;
        self.nodes += template.nodes.len();
        for node in plan.nodes() {
            let coverage = &mut self.coverage;
            coverage.pure_steps += node.pure_program.len();
            coverage.relay_reads += node
                .inputs
                .iter()
                .filter(|input| input.chain.iter().any(|&pin| plan.pin_owner(pin).is_none()))
                .count();
            coverage.relay_targets += node
                .exec_outputs
                .iter()
                .filter(|output| {
                    let direct = &template.pins[output.pin as usize].connected_to;
                    output.reach.iter().any(|(_, pin)| !direct.contains(pin))
                })
                .count();
            let firing = node
                .exec_outputs
                .iter()
                .filter(|output| !output.reach.is_empty())
                .count();
            coverage.fan_out_nodes += usize::from(firing > 1);
        }
        self.differences.extend(
            plan.verify(&template)
                .into_iter()
                .map(|difference| format!("{name}: {difference}")),
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn execution_plan_matches_the_interpreter_on_every_fixture_board() {
    let state = catalog_state().await;
    let registry = state.node_registry.read().await.node_registry.clone();
    let mut tally = Tally::default();

    for path in flowscript_fixtures() {
        let name = path.display().to_string();
        match apply_fixture(&path, state.clone()).await {
            Ok(board) => tally.check(&name, board, &registry),
            Err(error) => tally.skipped.push(format!("{name}: {error}")),
        }
    }

    let mut boards = Vec::new();
    collect_files(&ast_fixture_dir(), "board", &mut boards);
    for path in boards {
        let board = load_board_fixture(&path).await;
        tally.check(&path.display().to_string(), board, &registry);
    }

    eprintln!(
        "execution plan parity: {} boards, {} nodes verified, {:?}; {} skipped",
        tally.boards,
        tally.nodes,
        tally.coverage,
        tally.skipped.len()
    );
    for skipped in &tally.skipped {
        eprintln!("  skipped {skipped}");
    }
    assert!(
        tally.differences.is_empty(),
        "plan and interpreter differ:\n{}",
        tally.differences.join("\n")
    );
    assert!(
        tally.boards >= MIN_VERIFIED_BOARDS,
        "only {} boards verified, expected at least {MIN_VERIFIED_BOARDS}",
        tally.boards
    );
    let coverage = &tally.coverage;
    assert!(
        coverage.pure_steps > 0
            && coverage.relay_reads > 0
            && coverage.relay_targets > 0
            && coverage.fan_out_nodes > 0,
        "the corpus no longer exercises every part of the plan: {coverage:?}"
    );
}

/// [`execution_plan_matches_the_interpreter_on_every_fixture_board`] over real boards: every
/// current `.board` file under `FLOW_LIKE_PLAN_PARITY_BOARDS`, such as a desktop's
/// `projects/apps` folder, leaving out version history. Nothing runs, so no board reaches out.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "reads the boards under FLOW_LIKE_PLAN_PARITY_BOARDS"]
async fn execution_plan_matches_the_interpreter_on_stored_boards() {
    use flow_like::utils::compression::from_compressed;
    use flow_like_storage::object_store::{ObjectStore, local::LocalFileSystem};
    use flow_like_types::FromProto;

    let root = PathBuf::from(
        std::env::var_os("FLOW_LIKE_PLAN_PARITY_BOARDS")
            .expect("FLOW_LIKE_PLAN_PARITY_BOARDS names a folder of .board files"),
    );
    let store: Arc<dyn ObjectStore> =
        Arc::new(LocalFileSystem::new_with_prefix(&root).expect("a local store over the folder"));
    let state = catalog_state().await;
    let registry = state.node_registry.read().await.node_registry.clone();

    let mut paths = Vec::new();
    collect_files(&root, "board", &mut paths);
    paths.retain(|path| !path.components().any(|part| part.as_os_str() == "versions"));
    paths.sort();
    let mut tally = Tally::default();
    for path in paths {
        let name = path
            .strip_prefix(&root)
            .expect("collected under the root")
            .to_string_lossy()
            .to_string();
        match from_compressed::<flow_like_types::proto::Board>(
            store.clone(),
            Path::from(name.as_str()),
        )
        .await
        {
            Ok(proto) => tally.check(&name, Board::from_proto(proto), &registry),
            Err(error) => tally.skipped.push(format!("{name}: decode: {error}")),
        }
    }

    eprintln!(
        "stored boards: {} verified, {} nodes, {:?}; {} skipped",
        tally.boards,
        tally.nodes,
        tally.coverage,
        tally.skipped.len()
    );
    for skipped in &tally.skipped {
        eprintln!("  skipped {skipped}");
    }
    assert!(
        tally.differences.is_empty(),
        "plan and interpreter differ:\n{}",
        tally.differences.join("\n")
    );
    assert!(tally.boards > 0, "no board under {root:?} compiled");
}
