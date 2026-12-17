//! The plan engine must run a board exactly as the interpreter does. Each board here runs on
//! both engines, at log level Info and at Debug, and the observable outcome is compared: run
//! status, variable values, every log line with its node, the nodes the run kept traces for in
//! their order with the variables each trace snapshot names, the nodes it visited, and how many
//! node executions it counted.
//! The boards mix nodes with inline ops (integer math, variables, branch) and nodes that run
//! through their logic (loops, functions, arrays, logging), and include values that force an
//! inline op back onto its logic.

mod flowscript_support;

use flow_like::{
    flow::{
        ast::apply_flowscript_to_board,
        board::{Board, Layer, LayerType},
        compiled::{CompiledRunTemplate, ExecutionPlan},
        execution::{
            FrameAt, FrameEntry, InternalRun, LogLevel, RunCheckpoint, RunPayload,
            byte_store::{INLINE_BYTES_MAX, handle_hash},
            plan_run::ExecutionEngine,
        },
    },
    profile::Profile,
    state::{FlowLikeConfig, FlowLikeState},
    utils::http::HTTPClient,
};
use flow_like_storage::{
    Path,
    databases::vector::lancedb::connect_lance,
    files::store::{FlowLikeStore, local_store::LocalObjectStore},
};
use flow_like_types::{Value, intercom::BufferedInterComHandler, json::json};
use flowscript_support::{CATALOG, catalog_state};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::{Arc, atomic::Ordering},
};

#[derive(Debug, PartialEq)]
struct Outcome {
    status: String,
    variables: BTreeMap<String, Value>,
    logs: Vec<(String, String)>,
    traces: Vec<String>,
    snapshots: Vec<Option<Vec<String>>>,
    visited: BTreeSet<String>,
    nodes_executed: u64,
}

async fn board(state: &Arc<FlowLikeState>, source: &str) -> Board {
    let mut board = Board::new_detached(Some("engine-parity".to_string()), Path::default());
    board.log_level = LogLevel::Info;
    let applied = apply_flowscript_to_board(
        &mut board,
        source,
        &CATALOG.nodes,
        state.clone(),
        None,
        false,
    )
    .await
    .expect("fixture applies");
    assert!(
        applied.diagnostics.is_empty(),
        "fixture diagnostics: {:#?}",
        applied.diagnostics
    );
    board
}

async fn run(state: &Arc<FlowLikeState>, board: Board, engine: ExecutionEngine) -> Outcome {
    let mut run = start(state, board, engine).await;
    run.execute(state.clone()).await;
    outcome(&run).await
}

/// A run of `board` from its entry node on `engine`, before its first step.
async fn start(state: &Arc<FlowLikeState>, board: Board, engine: ExecutionEngine) -> InternalRun {
    let entry = board
        .nodes
        .values()
        .find(|node| node.start == Some(true))
        .expect("fixture has an entry node")
        .id
        .clone();
    let intercom = BufferedInterComHandler::new(
        Arc::new(|_events| Box::pin(async { Ok(()) })),
        Some(100),
        Some(400),
        Some(false),
    );
    let payload = RunPayload {
        id: entry,
        payload: None,
        runtime_variables: None,
        filter_secrets: Some(true),
    };
    let mut run = InternalRun::new(
        "engine-parity",
        Arc::new(board),
        None,
        state,
        &Profile::default(),
        &payload,
        false,
        intercom.into_callback(),
        None,
        None,
        HashMap::new(),
    )
    .await
    .expect("build internal run");
    run.set_execution_engine(engine);
    run
}

async fn outcome(run: &InternalRun) -> Outcome {
    let mut variables = BTreeMap::new();
    for variable in run.variables.lock().await.values() {
        let value = variable.value.lock().await.clone();
        variables.insert(variable.name.clone(), value);
    }
    let traces = run.get_traces().await;
    let logs = traces
        .iter()
        .flat_map(|trace| {
            trace
                .logs
                .iter()
                .map(|log| (trace.node_id.to_string(), log.message.clone()))
        })
        .collect();
    let trace_nodes = traces
        .iter()
        .map(|trace| trace.node_id.to_string())
        .collect();
    let snapshots = traces
        .iter()
        .map(|trace| {
            trace.variables.as_ref().map(|variables| {
                let mut names: Vec<String> = variables.iter().map(|v| v.name.clone()).collect();
                names.sort();
                names
            })
        })
        .collect();
    let visited = run
        .run
        .lock()
        .await
        .visited_nodes
        .keys()
        .map(|node_id| node_id.to_string())
        .collect();
    Outcome {
        status: format!("{:?}", run.get_status().await),
        variables,
        logs,
        traces: trace_nodes,
        snapshots,
        visited,
        nodes_executed: run.meta.get_nodes_executed(),
    }
}

/// What a run carries from one top-level step to the next.
#[derive(Debug, PartialEq)]
struct Carried {
    pins: Vec<Option<Value>>,
    variables: BTreeMap<String, Value>,
    exec_calls: BTreeMap<String, u64>,
    visited: BTreeMap<String, String>,
    nodes_executed: u64,
}

async fn carried(run: &InternalRun) -> Carried {
    let mut variables = BTreeMap::new();
    for variable in run.variables.lock().await.values() {
        variables.insert(variable.name.clone(), variable.value.lock().await.clone());
    }
    Carried {
        pins: run
            .pins
            .iter()
            .map(|pin| pin.get_cell().map(|cell| cell.to_json()))
            .collect(),
        variables,
        exec_calls: run
            .nodes
            .iter()
            .map(|(id, node)| (id.clone(), node.exec_calls.load(Ordering::Relaxed)))
            .collect(),
        visited: run
            .run
            .lock()
            .await
            .visited_nodes
            .iter()
            .map(|(id, level)| (id.to_string(), format!("{level:?}")))
            .collect(),
        nodes_executed: run.meta.get_nodes_executed(),
    }
}

/// The variables the plan updates in place, one entry per fused update, sorted.
async fn fused_variables(state: &Arc<FlowLikeState>, source: &str) -> Vec<String> {
    fused_bindings(state, board(state, source).await)
        .await
        .into_iter()
        .map(|(name, _)| name)
        .collect()
}

/// The variable each fused update of `board` changes, and whether the plan bound it to a
/// slot of the run's frame.
async fn fused_bindings(state: &Arc<FlowLikeState>, board: Board) -> Vec<(String, bool)> {
    let board = Arc::new(board);
    let registry = state.node_registry.read().await.node_registry.clone();
    let template = CompiledRunTemplate::from_board(board.clone(), &registry)
        .expect("fixture compiles to a template");
    let mut fused: Vec<(String, bool)> = ExecutionPlan::compile(&template)
        .nodes()
        .iter()
        .filter_map(|planned| planned.fused.as_ref())
        .map(|fused| {
            (
                board.variables[fused.reference.as_ref()].name.clone(),
                fused.variable.is_some(),
            )
        })
        .collect();
    fused.sort();
    fused
}

async fn assert_engines_agree(name: &str, source: &str) -> Outcome {
    assert_engines_agree_in(catalog_state().await, name, source).await
}

/// A catalog state whose project databases are local Lance tables under `dir`.
async fn lance_state(dir: &std::path::Path) -> Arc<FlowLikeState> {
    std::fs::create_dir_all(dir).expect("create the Lance test directory");
    let store = LocalObjectStore::new(dir.to_path_buf()).expect("open the Lance test store");
    let mut config = FlowLikeConfig::with_default_store(FlowLikeStore::Local(Arc::new(store)));
    let root = dir.to_path_buf();
    config.register_build_project_database(Arc::new(move |path: Path| {
        connect_lance(root.join(path.as_ref()).to_string_lossy().as_ref())
    }));
    let state = Arc::new(FlowLikeState::new(
        config,
        HTTPClient::new_without_refetch(),
    ));
    state
        .node_registry()
        .write()
        .await
        .push_nodes(CATALOG.logic.clone());
    state
}

/// The Info outcome, once both engines agree on it and on the Debug one.
async fn assert_engines_agree_in(state: Arc<FlowLikeState>, name: &str, source: &str) -> Outcome {
    let mut board = board(&state, source).await;
    let interpreted = run(&state, board.clone(), ExecutionEngine::Interpreter).await;
    let planned = run(&state, board.clone(), ExecutionEngine::Plan).await;
    assert_eq!(planned, interpreted, "{name}: the plan engine diverged");

    board.log_level = LogLevel::Debug;
    let debug_interpreted = run(&state, board.clone(), ExecutionEngine::Interpreter).await;
    let debug_planned = run(&state, board, ExecutionEngine::Plan).await;
    assert_eq!(
        debug_planned, debug_interpreted,
        "{name}: the plan engine diverged at Debug"
    );
    assert!(
        debug_interpreted.snapshots.iter().any(Option::is_some),
        "{name}: a Debug run snapshots the variables into its traces"
    );
    interpreted
}

fn p0_fixture(name: &str, n: usize) -> String {
    let path = format!(
        "{}/benches/fixtures/runtime_p0/{name}.flowscript",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read {path}: {error}"))
        .replace("__N__", &n.to_string())
}

#[flow_like_types::tokio::test(flavor = "multi_thread")]
async fn engines_agree_on_branches_functions_and_fallbacks() {
    let outcome = assert_engines_agree(
        "engine_parity",
        include_str!("fixtures/engine_parity.flowscript"),
    )
    .await;
    assert_eq!(outcome.status, "Success");
    assert_eq!(outcome.variables["evens"], Value::from(12));
    assert_eq!(outcome.variables["odds"], Value::from(12));
    assert!(
        outcome
            .logs
            .iter()
            .any(|(_, message)| message == "Divided by Zero"),
        "the division by zero must reach the modulo node's own logic"
    );
}

#[flow_like_types::tokio::test(flavor = "multi_thread")]
async fn engines_agree_on_logging_formatting_and_field_reads() {
    let outcome = assert_engines_agree(
        "engine_parity_inline_ops",
        include_str!("fixtures/engine_parity_inline_ops.flowscript"),
    )
    .await;
    assert_eq!(outcome.status, "Success");
    assert_eq!(outcome.variables["seen"], Value::from(6));
    assert_eq!(outcome.variables["fields"], Value::from(6 * (2 + 5 + 8)));
    assert_eq!(outcome.variables["lookups"], Value::from(6));
    assert_eq!(outcome.variables["line"], Value::from("seen 5 of 5"));
    let lines = |message: &str| {
        outcome
            .logs
            .iter()
            .filter(|(_, logged)| logged == message)
            .count()
    };
    assert_eq!(lines("constant line"), 6);
    assert_eq!(lines("step 4 after 4 late true"), 1);
    assert_eq!(lines("3"), 1);
    assert_eq!(lines("toasted"), 1);
}

#[flow_like_types::tokio::test(flavor = "multi_thread")]
async fn engines_agree_on_text_boolean_and_array_reads() {
    let outcome = assert_engines_agree(
        "engine_parity_text_ops",
        include_str!("fixtures/engine_parity_text_ops.flowscript"),
    )
    .await;
    assert_eq!(outcome.status, "Success");
    assert_eq!(outcome.variables["flags"], Value::from(41));
    assert_eq!(outcome.variables["lengths"], Value::from(16));
    assert_eq!(outcome.variables["misses"], Value::from(1));
    assert_eq!(
        outcome.variables["texts"],
        Value::from("#lph#,Bet#,bet#,g#mm#,")
    );
    assert!(
        outcome
            .logs
            .iter()
            .any(|(_, message)| message == "  alpha "),
        "a string element is logged as it is, untrimmed"
    );
}

#[flow_like_types::tokio::test(flavor = "multi_thread")]
async fn engines_agree_on_a_straight_line_of_inline_steps() {
    let outcome = assert_engines_agree(
        "engine_parity_straight_line",
        include_str!("fixtures/engine_parity_straight_line.flowscript"),
    )
    .await;
    assert_eq!(outcome.status, "Success");
    assert_eq!(outcome.logs.len(), 9);
    assert_eq!(
        outcome.logs.last().map(|(_, message)| message.as_str()),
        outcome.variables["label"].as_str()
    );
}

#[flow_like_types::tokio::test(flavor = "multi_thread")]
async fn engines_agree_on_variable_updates() {
    let outcome = assert_engines_agree(
        "engine_parity_updates",
        include_str!("fixtures/engine_parity_updates.flowscript"),
    )
    .await;
    assert_eq!(outcome.status, "Success");
    let ints = |values: std::ops::Range<i64>| Value::from(values.collect::<Vec<_>>());
    let mut items: Vec<i64> = (0..12).collect();
    items.push(99);
    assert_eq!(outcome.variables["items"], Value::from(items));
    assert_eq!(outcome.variables["lengths"], ints(0..12));
    assert_eq!(
        outcome.variables["shared"],
        Value::from((0..12).map(|i| i * 2).collect::<Vec<i64>>())
    );
    assert_eq!(
        outcome.variables["seen"],
        Value::from((1..=12).sum::<i64>())
    );
    let mut other: Vec<i64> = (0..12).collect();
    other.push(100);
    assert_eq!(outcome.variables["other"], Value::from(other));
    assert_eq!(outcome.variables["names"], Value::from(vec!["n"; 12]));
    let grid: Vec<i64> = (0..12).map(|i| i * 3).collect();
    assert_eq!(outcome.variables["grid"], Value::from(grid.clone()));
    let mut list = grid;
    list[1] = 5;
    assert_eq!(
        outcome.variables["record"],
        json!({"count": 11, "meta": {"last": 22}, "list": list})
    );

    let fused = fused_variables(
        &catalog_state().await,
        include_str!("fixtures/engine_parity_updates.flowscript"),
    )
    .await;
    assert_eq!(
        fused,
        [
            "grid", "items", "items", "lengths", "names", "record", "record", "record", "record"
        ],
        "`shared`'s update has a second reader of its result and `other` reads `items`: neither \
         fuses. `lengths` reads itself through a second, separate read, which copy-on-write keeps \
         apart, and fuses because `array::length` runs inline"
    );
}

/// Assigning one variable to another shares the value. An in-place update of either, fused or
/// through `pushRef`, copies it first, so the other keeps what it was assigned.
#[flow_like_types::tokio::test(flavor = "multi_thread")]
async fn engines_agree_when_variables_share_a_value() {
    let source = include_str!("fixtures/engine_parity_aliasing.flowscript");
    let outcome = assert_engines_agree("engine_parity_aliasing", source).await;
    assert_eq!(outcome.status, "Success");
    for (name, value) in [
        ("base", json!([1, 2, 3, 4])),
        ("alias", json!([1, 2])),
        ("refAlias", json!([1, 2, 3])),
        ("record", json!({"a": 1, "b": 2})),
        ("recordAlias", json!({"a": 1})),
        ("grid", json!([0, 7, 0])),
        ("gridAlias", json!([0, 0, 0])),
        ("count", json!(2)),
        ("countAlias", json!(1)),
    ] {
        assert_eq!(outcome.variables[name], value, "{name}");
    }

    let state = catalog_state().await;
    let board = board(&state, source).await;
    let bound = |name: &str, frame: bool| (name.to_string(), frame);
    assert_eq!(
        fused_bindings(&state, board.clone()).await,
        [
            bound("base", true),
            bound("grid", true),
            bound("record", true),
            bound("record", true)
        ]
    );

    let mut shadowed = board;
    let base = shadowed
        .variables
        .values()
        .find(|variable| variable.name == "base")
        .expect("the fixture declares base")
        .clone();
    let mut function = Layer::new(
        "shadow".to_string(),
        "Shadow".to_string(),
        LayerType::Function,
    );
    function.variables.insert(base.id.clone(), base);
    shadowed.layers.insert(function.id.clone(), function);
    assert_eq!(
        fused_bindings(&state, shadowed).await,
        [
            bound("base", false),
            bound("grid", true),
            bound("record", true),
            bound("record", true)
        ],
        "a variable a layer declares too stays out of the frame: a local scope could shadow it"
    );
}

/// Checkpoints `source` after every top-level step, encodes it, and resumes it in a fresh run
/// of the same board, on either engine and across engines, at Info and at Debug. The resumed
/// run starts with what the checkpointed run carried and ends as the uninterrupted run does;
/// the two runs together log and trace what the uninterrupted run does.
async fn assert_resumes(state: &Arc<FlowLikeState>, name: &str, source: &str) {
    let mut board = board(state, source).await;
    for level in [LogLevel::Info, LogLevel::Debug] {
        board.log_level = level;
        assert_resumes_at(state, name, &board).await;
    }
}

async fn assert_resumes_at(state: &Arc<FlowLikeState>, name: &str, board: &Board) {
    use ExecutionEngine::{Interpreter, Plan};
    let level = board.log_level;
    for (first_engine, resumed_engine) in [
        (Interpreter, Interpreter),
        (Plan, Plan),
        (Interpreter, Plan),
        (Plan, Interpreter),
    ] {
        let whole = run(state, board.clone(), resumed_engine).await;
        let mut steps = 1;
        loop {
            let case = format!(
                "{name} at {level:?}: {first_engine:?} resumed on {resumed_engine:?} after {steps} steps"
            );
            let mut first = start(state, board.clone(), first_engine).await;
            let mut stepped = 0;
            while stepped < steps && first.debug_step(state.clone()).await {
                stepped += 1;
            }
            if stepped < steps {
                break;
            }
            let bytes = first
                .checkpoint()
                .await
                .unwrap_or_else(|error| panic!("{case}: {error}"))
                .encode();
            let checkpoint = RunCheckpoint::decode(&bytes).expect("the checkpoint decodes");
            assert_eq!(checkpoint.encode(), bytes, "{case}: encoding is canonical");

            let mut resumed = start(state, board.clone(), resumed_engine).await;
            resumed
                .resume_from(&checkpoint)
                .await
                .unwrap_or_else(|error| panic!("{case}: {error}"));
            assert_eq!(carried(&resumed).await, carried(&first).await, "{case}");
            let again = resumed
                .checkpoint()
                .await
                .expect("checkpoint the resumed run");
            assert_eq!(
                again.encode(),
                bytes,
                "{case}: resumed, the run checkpoints the same"
            );
            resumed.execute(state.clone()).await;
            let (before, after) = (outcome(&first).await, outcome(&resumed).await);
            assert_eq!(after.status, whole.status, "{case}");
            assert_eq!(after.variables, whole.variables, "{case}");
            assert_eq!(after.visited, whole.visited, "{case}");
            assert_eq!(after.nodes_executed, whole.nodes_executed, "{case}");
            assert_eq!([before.logs, after.logs].concat(), whole.logs, "{case}");
            assert_eq!(
                [before.traces, after.traces].concat(),
                whole.traces,
                "{case}"
            );
            assert_eq!(
                [before.snapshots, after.snapshots].concat(),
                whole.snapshots,
                "{case}"
            );
            steps += 1;
        }
        assert!(steps > 3, "{name} takes only {} top-level steps", steps - 1);
    }
}

#[flow_like_types::tokio::test(flavor = "multi_thread")]
async fn runs_resumed_from_a_checkpoint_end_as_uninterrupted_runs() {
    let state = catalog_state().await;
    let floats = include_str!("fixtures/engine_parity_floats.flowscript").replace("__TAIL__", "");
    let loops = loops_fixture();
    let bytes = bytes_fixture(3);
    for (name, source) in [
        (
            "engine_parity",
            include_str!("fixtures/engine_parity.flowscript"),
        ),
        (
            "engine_parity_inline_ops",
            include_str!("fixtures/engine_parity_inline_ops.flowscript"),
        ),
        (
            "engine_parity_straight_line",
            include_str!("fixtures/engine_parity_straight_line.flowscript"),
        ),
        (
            "engine_parity_updates",
            include_str!("fixtures/engine_parity_updates.flowscript"),
        ),
        (
            "engine_parity_aliasing",
            include_str!("fixtures/engine_parity_aliasing.flowscript"),
        ),
        ("floats", floats.as_str()),
        ("loops", loops.as_str()),
        ("bytes", bytes.as_str()),
        (
            "loops_nested",
            include_str!("fixtures/engine_parity_loops_nested.flowscript"),
        ),
    ] {
        assert_resumes(&state, name, source).await;
    }

    use ExecutionEngine::Plan;
    let mut aliasing = start(
        &state,
        board(
            &state,
            include_str!("fixtures/engine_parity_aliasing.flowscript"),
        )
        .await,
        Plan,
    )
    .await;
    assert!(aliasing.debug_step(state.clone()).await);
    let checkpoint = aliasing
        .checkpoint()
        .await
        .expect("checkpoint the aliasing run");
    let mut other = start(
        &state,
        board(
            &state,
            include_str!("fixtures/engine_parity_straight_line.flowscript"),
        )
        .await,
        Plan,
    )
    .await;
    let error = other
        .resume_from(&checkpoint)
        .await
        .expect_err("a checkpoint resumes only into its own template")
        .to_string();
    assert!(error.contains("another template"), "{error}");
}

/// A fused update that would fail runs through its node's logic and fails there, with the
/// variable as it was: no half-written path, no element written out of bounds. At the top
/// level the failure ends the run; in a loop body the loop logs it and goes on.
#[flow_like_types::tokio::test(flavor = "multi_thread")]
async fn engines_agree_when_an_update_fails() {
    let template = include_str!("fixtures/engine_parity_update_failure.flowscript");
    for (failing, variable, error) in [
        (
            r#"record = struct::set({ structIn: record, field: "meta.tags[0]", value: 1 })"#,
            "record",
            "Cannot index non-array",
        ),
        (
            r#"record = struct::set({ structIn: record, field: "kept.deeper.x", value: 1 })"#,
            "record",
            "Cannot traverse field 'deeper' on non-object",
        ),
        (
            "grid = array::setIndex({ arrayIn: grid, index: 7, value: 1 })",
            "grid",
            "Index 7 out of bounds (array length: 3)",
        ),
    ] {
        for in_loop in [false, true] {
            let (top, body) = if in_loop {
                ("", failing)
            } else {
                (failing, "")
            };
            let source = template.replace("__TOP__", top).replace("__LOOP__", body);
            let case = format!("{failing} (in a loop: {in_loop})");
            let outcome = assert_engines_agree(&case, &source).await;
            if !in_loop {
                assert_ne!(outcome.status, "Success", "{case}");
            }
            assert!(
                outcome
                    .logs
                    .iter()
                    .any(|(_, message)| message.contains(error)),
                "{case}: no log carries `{error}`: {:#?}",
                outcome.logs
            );
            assert_eq!(outcome.variables["record"], json!({"kept": 1}), "{case}");
            assert_eq!(outcome.variables["grid"], json!([9, 2, 3]), "{case}");
            let mut fused = vec!["grid", "record", variable];
            fused.sort();
            assert_eq!(
                fused_variables(&catalog_state().await, &source).await,
                fused,
                "{case}"
            );
        }
    }
}

fn bytes_fixture(len: usize) -> String {
    include_str!("fixtures/engine_parity_bytes.flowscript").replace("__TEXT__", &"b".repeat(len))
}

/// Buffers up to 16 KiB travel as byte cells, which array ops read as their bytes. A larger
/// one goes into the run's byte store as a handle: an op whose input carries the handle runs
/// through its logic, which expands it, and a fused update of a variable holding one runs
/// there once, after which the variable holds none. Ops on values without handles stay
/// inline while the run holds a store. The 70-member lists are long enough for the ops to
/// remember their scans.
#[flow_like_types::tokio::test(flavor = "multi_thread")]
async fn engines_agree_on_byte_buffers() {
    for len in [3, INLINE_BYTES_MAX + 1] {
        let case = format!("a buffer of {len} bytes");
        let outcome = assert_engines_agree(&case, &bytes_fixture(len)).await;
        assert_eq!(outcome.status, "Success", "{case}");
        let buffer = json!(vec![b'b'; len]);
        let record = json!({"list": [1, buffer]});
        let data = &outcome.variables["data"];
        assert_eq!(
            handle_hash(data).is_some(),
            len > INLINE_BYTES_MAX,
            "{case}"
        );
        if len <= INLINE_BYTES_MAX {
            assert_eq!(*data, buffer, "{case}");
            assert_eq!(outcome.variables["record"], record, "{case}");
        }
        let wide: Vec<i64> = (0..70).collect();
        let mut long: Vec<Value> = wide[..69].iter().map(|&n| json!(n)).collect();
        long.push(data.clone());
        assert_eq!(outcome.variables["long"], Value::Array(long), "{case}");
        let head = json!([0, 1, 127]);
        let tail = json!([1, 127, 128]);
        for (name, value) in [
            ("wide", json!(wide)),
            ("last", buffer.clone()),
            ("grown", json!([1, buffer, 0, 1, 2, 3])),
            ("stash", json!([1, buffer, 0, 1, 2, 3, record])),
            ("picked", buffer.clone()),
            ("copy", json!([1, buffer, record])),
            ("patched", json!([5, buffer])),
            ("refs", json!([head, tail, head, tail, record])),
            ("grid", json!([record, record, record])),
            ("counts", json!([3, 3, 0, 3, 3, 1, 3, 3, 0, 3, 3, 1])),
            ("items", json!([0, 1, 2, 3])),
            ("total", json!(8 * len + 14 + 6 + 6)),
            (
                "rendered",
                json!(format!("{}[104,105]", record.to_string())),
            ),
            ("text", json!(format!("{}!", "b".repeat(len)))),
        ] {
            assert_eq!(outcome.variables[name], value, "{case}: {name}");
        }
    }
    assert_eq!(
        fused_variables(&catalog_state().await, &bytes_fixture(3)).await,
        [
            "grid", "holder", "holder", "items", "record", "record", "stash", "stash", "wide"
        ]
    );
}

const SUM: [f64; 3] = [4.0, 3.0, 0.0];
const SCALED: [f64; 3] = [2.0, 6.0, 0.0];

fn norm(values: &[f64]) -> f64 {
    values.iter().map(|value| value * value).sum::<f64>().sqrt()
}

#[flow_like_types::tokio::test(flavor = "multi_thread")]
async fn engines_agree_on_float_math_and_vectors() {
    let template = include_str!("fixtures/engine_parity_floats.flowscript");
    let outcome = assert_engines_agree("floats", &template.replace("__TAIL__", "")).await;
    assert_eq!(outcome.status, "Success", "{:#?}", outcome.logs);
    let (mut x, mut total, mut holds) = (0.5f64, 0.0f64, 0i64);
    for _ in 0..5 {
        x = x * 1.5 + 0.25;
        total = total + x / 2.0 - x.powf(0.5);
        holds +=
            i64::from(x > 1.0) + 10 * i64::from(x <= 2.0) + 100 * i64::from((x - 2.0).abs() <= 0.5);
    }
    let mean = SCALED.iter().sum::<f64>() / 3.0;
    let variance = SCALED
        .iter()
        .map(|value| (value - mean).powi(2))
        .sum::<f64>()
        / 3.0;
    assert_eq!(outcome.variables["total"], json!(total));
    assert_eq!(outcome.variables["holds"], json!(holds));
    assert_eq!(outcome.variables["quotient"], json!(0.0));
    assert_eq!(outcome.variables["overflow"], Value::Null);
    assert_eq!(outcome.variables["vectors"], json!([2.0, 5.0, 0.0]));
    assert_eq!(
        outcome.variables["scalars"],
        json!([SUM.iter().sum::<f64>(), variance.sqrt()])
    );
    assert!(
        outcome
            .logs
            .iter()
            .any(|(_, message)| message == "overflow null 0.0"),
        "{:#?}",
        outcome.logs
    );
}

/// Normalize, dot, cosine and cross run only with `flow-like-catalog-std/execute`:
/// `cargo test -p flow-like-catalog --features flow-like-catalog-std/execute --test
/// execution_engines -- --include-ignored vector_geometry`.
#[flow_like_types::tokio::test(flavor = "multi_thread")]
#[cfg_attr(
    not(feature = "portable-execute"),
    ignore = "needs flow-like-catalog-std/execute"
)]
async fn engines_agree_on_vector_geometry() {
    let outcome = assert_engines_agree(
        "vector_geometry",
        include_str!("fixtures/engine_parity_vector_geometry.flowscript"),
    )
    .await;
    assert_eq!(outcome.status, "Success", "{:#?}", outcome.logs);
    let unit = SCALED.map(|value| value / norm(&SCALED));
    let dot = SUM.iter().zip(&SCALED).map(|(a, b)| a * b).sum::<f64>();
    assert_eq!(
        outcome.variables["vectors"],
        json!([unit[0], unit[1] - 1.0, unit[2]])
    );
    assert_eq!(
        outcome.variables["scalars"],
        json!([dot, dot / (norm(&SUM) * norm(&SCALED))])
    );
    let logged = |line: &str| outcome.logs.iter().any(|(_, message)| message == line);
    assert!(logged("zero null"), "{:#?}", outcome.logs);
    assert!(
        logged("cross [\n  0.0,\n  0.0,\n  1.0\n]"),
        "{:#?}",
        outcome.logs
    );
}

#[flow_like_types::tokio::test(flavor = "multi_thread")]
async fn engines_agree_when_float_math_reads_an_overflow() {
    let template = include_str!("fixtures/engine_parity_floats.flowscript");
    let source = template.replace("__TAIL__", "total = total + big * big");
    let outcome = assert_engines_agree("floats_overflow", &source).await;
    assert_ne!(outcome.status, "Success");
    assert!(
        outcome
            .logs
            .iter()
            .any(|(_, message)| message.contains("invalid type: null, expected f64")),
        "{:#?}",
        outcome.logs
    );
}

/// A query result read by length, index and a loop renders only the rows they reach, and every
/// reader sees the JSON the query node wrote before results stayed in Arrow. Needs
/// `flow-like-catalog-data/execute`: `cargo test -p flow-like-catalog --features
/// flow-like-catalog-std/execute,flow-like-catalog-data/execute --test execution_engines --
/// --include-ignored query_rows`.
#[flow_like_types::tokio::test(flavor = "multi_thread")]
#[cfg_attr(
    not(feature = "portable-execute"),
    ignore = "needs flow-like-catalog-data/execute"
)]
async fn engines_agree_on_query_rows() {
    let outcome = assert_engines_agree(
        "query_rows",
        include_str!("fixtures/engine_parity_query_rows.flowscript"),
    )
    .await;
    assert_eq!(outcome.status, "Success", "{:#?}", outcome.logs);
    let rows: Vec<Value> = (0..12)
        .map(|id| json!({"id": id, "label": format!("row-{id}"), "half": id as f64 * 0.5}))
        .collect();
    assert_eq!(outcome.variables["total"], json!(66));
    assert_eq!(outcome.variables["count"], json!(24));
    assert_eq!(outcome.variables["picked"], json!("row-5"));
    assert_eq!(outcome.variables["missing"], json!(false));
    assert_eq!(
        outcome.variables["seen"],
        json!((0..12).map(|id| format!("row-{id}")).collect::<Vec<_>>())
    );
    assert_eq!(outcome.variables["rows"], Value::Array(rows));
}

/// Once a query keeps its DataFusion session in the execution cache, the run refuses a
/// checkpoint: the session and the tables registered on it live only in this process.
#[flow_like_types::tokio::test(flavor = "multi_thread")]
#[cfg_attr(
    not(feature = "portable-execute"),
    ignore = "needs flow-like-catalog-data/execute"
)]
async fn runs_holding_a_query_session_refuse_a_checkpoint() {
    let state = catalog_state().await;
    let board = board(
        &state,
        include_str!("fixtures/engine_parity_query_rows.flowscript"),
    )
    .await;
    for engine in [ExecutionEngine::Interpreter, ExecutionEngine::Plan] {
        let mut run = start(&state, board.clone(), engine).await;
        assert!(run.debug_step(state.clone()).await);
        run.checkpoint()
            .await
            .expect("before the query the run checkpoints");
        let mut refused = None;
        while refused.is_none() && run.debug_step(state.clone()).await {
            refused = run.checkpoint().await.err().map(|error| error.to_string());
        }
        let refused = refused.expect("the run refuses a checkpoint once its session exists");
        assert!(
            refused.contains("execution cache holds df_session"),
            "{refused}"
        );
    }
}

#[flow_like_types::tokio::test(flavor = "multi_thread")]
#[cfg_attr(
    not(feature = "portable-execute"),
    ignore = "needs flow-like-catalog-data/execute"
)]
async fn engines_agree_on_lance_rows() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("engine-parity-lance-{}", std::process::id()));
    let outcome = assert_engines_agree_in(
        lance_state(&dir).await,
        "lance_rows",
        include_str!("fixtures/engine_parity_lance_rows.flowscript"),
    )
    .await;
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(outcome.status, "Success", "{:#?}", outcome.logs);
    let labels =
        |ids: std::ops::Range<i64>| json!(ids.map(|id| format!("row-{id}")).collect::<Vec<_>>());
    let rows: Vec<Value> = (10..22)
        .map(|id| {
            json!({
                "id": id,
                "label": format!("row-{id}"),
                "score": id as f64 * 0.25,
                "vector": [id as f64, 1.0, 0.5],
            })
        })
        .collect();
    assert_eq!(outcome.variables["count"], json!(52));
    assert_eq!(outcome.variables["total"], json!((10..22).sum::<i64>()));
    assert_eq!(outcome.variables["seen"], labels(10..22));
    assert_eq!(outcome.variables["picked"], json!("row-3"));
    assert_eq!(outcome.variables["missing"], json!(false));
    assert_eq!(
        outcome.variables["parallelIds"],
        json!((0..40).collect::<Vec<i64>>())
    );
    assert_eq!(
        outcome.variables["nearest"],
        json!(["row-3", "row-4", "row-5"])
    );
    assert_eq!(outcome.variables["batchSizes"], json!([5, 5, 2]));
    assert_eq!(outcome.variables["batchStarts"], json!([0, 16, 32]));
    assert_eq!(outcome.variables["rows"], Value::Array(rows.clone()));
    let appended = (40..43).map(|id| {
        json!({
            "id": id,
            "label": format!("row-{id}"),
            "score": id as f64 * 0.25,
            "vector": [id as f64, 1.0, 0.5],
        })
    });
    assert_eq!(
        outcome.variables["copiedRows"],
        Value::Array(rows.into_iter().chain(appended).collect())
    );
    assert_eq!(outcome.variables["idType"], json!("Int64"));
    assert_eq!(
        outcome.variables["labelType"],
        json!("Utf8"),
        "read rows made the table as Arrow; the JSON path makes LargeUtf8"
    );
}

/// `outcome` with every node id, in traces, visits and log messages, as its node's name: a
/// board imported from FlowScript gets fresh ids, so only names compare across processes.
fn named(outcome: &Outcome, board: &Board) -> Value {
    let names: HashMap<&str, &str> = board
        .nodes
        .values()
        .chain(board.layers.values().flat_map(|layer| layer.nodes.values()))
        .map(|node| (node.id.as_str(), node.name.as_str()))
        .collect();
    let name = |id: &str| names.get(id).copied().unwrap_or(id).to_string();
    let message = |text: &str| {
        names
            .iter()
            .fold(text.to_string(), |text, (id, name)| text.replace(id, name))
    };
    let visited: BTreeSet<String> = outcome.visited.iter().map(|id| name(id)).collect();
    json!({
        "status": outcome.status,
        "variables": outcome.variables,
        "logs": outcome
            .logs
            .iter()
            .map(|(id, text)| json!([name(id), message(text)]))
            .collect::<Vec<_>>(),
        "traces": outcome.traces.iter().map(|id| name(id)).collect::<Vec<_>>(),
        "visited": visited,
        "nodes_executed": outcome.nodes_executed,
    })
}

/// Loops as they ran while their bodies ran inside the loop node's `run` (before stage 6d),
/// recorded in `fixtures/golden/`. Both engines must keep it. `UPDATE_LOOP_GOLDEN=1` records
/// it again.
fn loops_fixture() -> String {
    include_str!("fixtures/engine_parity_loops.flowscript").replace(
        "__AFTER__",
        r#"array::pushRef({ varRef: "after", value: value })"#,
    )
}

/// Every top-level step of the loop fixtures checkpointed: loops park on the run stack, so
/// checkpoints land inside them, with a frame for each loop running inside another loop's
/// chain, entered as a chain's root or as a node of its walk.
#[flow_like_types::tokio::test(flavor = "multi_thread")]
async fn checkpoints_land_inside_loops() {
    let state = catalog_state().await;
    let mut entries = BTreeSet::new();
    let mut positions = BTreeSet::new();
    let mut deepest = 0;
    for source in [
        loops_fixture(),
        include_str!("fixtures/engine_parity_loops_nested.flowscript").to_string(),
    ] {
        let board = board(&state, &source).await;
        for engine in [ExecutionEngine::Interpreter, ExecutionEngine::Plan] {
            let mut run = start(&state, board.clone(), engine).await;
            while run.debug_step(state.clone()).await {
                let checkpoint = run.checkpoint().await.expect("a stepped run checkpoints");
                for frames in checkpoint
                    .strands
                    .iter()
                    .filter_map(|strand| strand.frames.as_ref())
                {
                    deepest = deepest.max(frames.frames.len());
                    for frame in &frames.frames {
                        if frame.next_root < frame.roots.len() as u64 {
                            positions.insert("between roots");
                        }
                        entries.insert(match frame.entry {
                            FrameEntry::Strand => "strand",
                            FrameEntry::Root => "root",
                            FrameEntry::Walked { .. } => "walked",
                        });
                        positions.insert(match &frame.at {
                            FrameAt::ChainsDone => "chains done",
                            FrameAt::ChainEnded(Ok(())) => "chain ended",
                            FrameAt::ChainEnded(Err(_)) => "chain failed",
                            FrameAt::Root(_) => "root",
                            FrameAt::Walk { root: Some(_), .. } => "walk in the root's context",
                            FrameAt::Walk { root: None, .. } => "walk in the node's context",
                            FrameAt::RootDriving => "root drives",
                        });
                    }
                }
            }
        }
    }
    assert!(deepest >= 2, "no loop ran inside another loop's frame");
    assert_eq!(
        entries,
        BTreeSet::from(["root", "strand", "walked"]),
        "frame entries"
    );
    for position in [
        "chains done",
        "chain ended",
        "chain failed",
        "root",
        "walk in the root's context",
        "root drives",
        "between roots",
    ] {
        assert!(
            positions.contains(position),
            "no checkpoint at `{position}`: {positions:?}"
        );
    }
}

/// The break loop runs the pure nodes its break pin reads again after each chain, so a
/// condition over a variable the body changes ends the loop.
#[flow_like_types::tokio::test(flavor = "multi_thread")]
async fn a_break_loop_ends_on_a_condition_its_body_changes() {
    let outcome = assert_engines_agree(
        "engine_parity_loops_nested",
        include_str!("fixtures/engine_parity_loops_nested.flowscript"),
    )
    .await;
    assert_eq!(outcome.status, "Success");
    assert_eq!(outcome.variables["rows"], json!(3));
    assert_eq!(outcome.variables["taken"], json!([1, 2, 3]));
    assert_eq!(outcome.variables["pairs"], json!(183));
    assert_eq!(outcome.variables["arms"], json!("x1y1x2y2b"));
    assert!(
        outcome
            .logs
            .iter()
            .any(|(_, message)| message == "broke after 3 with 183"),
        "{:?}",
        outcome.logs
    );
}

#[flow_like_types::tokio::test(flavor = "multi_thread")]
async fn loops_run_as_they_did_inside_their_node() {
    let template = include_str!("fixtures/engine_parity_loops.flowscript");
    let cases = [
        ("loops", loops_fixture()),
        (
            "loops_failing_body",
            template.replace(
                "__AFTER__",
                "after = array::setIndex({ arrayIn: after, index: 5, value: value })",
            ),
        ),
    ];
    let state = catalog_state().await;
    for (name, source) in cases {
        let board = board(&state, &source).await;
        let interpreted = run(&state, board.clone(), ExecutionEngine::Interpreter).await;
        let planned = run(&state, board.clone(), ExecutionEngine::Plan).await;
        assert_eq!(planned, interpreted, "{name}: the plan engine diverged");
        let named = named(&interpreted, &board);
        let path = format!(
            "{}/tests/fixtures/golden/{name}.json",
            env!("CARGO_MANIFEST_DIR")
        );
        if std::env::var_os("UPDATE_LOOP_GOLDEN").is_some() {
            std::fs::create_dir_all(std::path::Path::new(&path).parent().unwrap()).unwrap();
            std::fs::write(&path, serde_json::to_string_pretty(&named).unwrap() + "\n").unwrap();
            continue;
        }
        let golden: Value = serde_json::from_str(
            &std::fs::read_to_string(&path).expect("the golden outcome is recorded"),
        )
        .unwrap();
        assert_eq!(named, golden, "{name}");
    }
}

#[flow_like_types::tokio::test(flavor = "multi_thread")]
async fn engines_agree_on_the_runtime_p0_fixtures() {
    for name in [
        "scalar_loop",
        "array_push_copy",
        "array_push_ref",
        "array_transform",
    ] {
        let outcome = assert_engines_agree(name, &p0_fixture(name, 40)).await;
        assert_eq!(outcome.status, "Success", "{name}");
    }
}

#[flow_like_types::tokio::test(flavor = "multi_thread")]
async fn engines_agree_on_the_complete_catalog_board() {
    let outcome = assert_engines_agree(
        "execution_chain",
        include_str!("fixtures/execution_chain.flowscript"),
    )
    .await;
    assert_eq!(outcome.status, "Success");
}
