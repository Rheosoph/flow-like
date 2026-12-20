//! Runtime P0 benchmark: the baseline for the compiled execution plan
//! (todo/flow-like-sdk-runtime-plan-v2.md, section 09b).
//!
//!   cargo bench -p flow-like-catalog --bench runtime_p0 \
//!     --features mimalloc,flow-like-catalog-std/execute,flow-like-catalog-data/execute
//!
//! Set RUNTIME_P0_VALIDATE=1 to run every workload once, check its result and print the
//! board size and one wall-clock run instead of benchmarking. Criterion name filters work as
//! usual after `--`, and RUNTIME_P0_FILTER narrows validation the same way. RUNTIME_P0_NODES=1
//! adds a per-workload histogram of node types to the validation output. RUNTIME_P0_SPIN=<s>
//! runs the first workload RUNTIME_P0_FILTER matches over and over for that many seconds, for
//! a sampling profiler such as `sample <pid>`, and prints the mean time to build, execute and
//! drop a run. RUNTIME_P0_ENGINES=<rounds> times every workload RUNTIME_P0_FILTER selects on
//! the interpreter and on the plan, interleaved, and prints the medians and the median
//! per-round plan/interpreter ratio. RUNTIME_P0_LEVEL=debug or =info runs spin and engine
//! comparison boards at that log level instead of Fatal.
//!
//! Every mode builds its runs from one compiled template per workload, as hosts do with their
//! template cache. Outside spin mode only execution is timed.

#[cfg(feature = "mimalloc")]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use std::{
    collections::HashMap,
    fmt::Write as _,
    hint::black_box,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use criterion::{BenchmarkGroup, Criterion, measurement::WallTime};
use flow_like::{
    flow::{
        ast::apply_flowscript_to_board,
        board::Board,
        compiled::CompiledRunTemplate,
        execution::{InternalRun, LogLevel, RunPayload, RunStatus, plan_run::ExecutionEngine},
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
use flow_like_types::{
    Value,
    intercom::{BufferedInterComHandler, InterComCallback},
    json, tokio,
};

const FANOUT_FIELDS: usize = 16;
const EMBEDDING_DIMS: usize = 1536;

struct Workload {
    group: &'static str,
    name: String,
    source: String,
    payload: Option<Value>,
    expected: i64,
}

fn fixture(name: &str, n: usize) -> String {
    let path = format!(
        "{}/benches/fixtures/runtime_p0/{name}.flowscript",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read runtime_p0 fixture {path}: {error}"))
        .replace("__N__", &n.to_string())
}

fn workload(group: &'static str, fixture_name: &str, n: usize, expected: i64) -> Workload {
    Workload {
        group,
        name: n.to_string(),
        source: fixture(fixture_name, n),
        payload: None,
        expected,
    }
}

fn impure_mixed_source(steps: usize) -> String {
    let mut body = String::new();
    for k in 0..steps {
        let line = match k % 6 {
            0 => format!("acc = acc + {k}"),
            1 => "acc = acc * 3 % 1000003".to_string(),
            2 => format!("log::info({{ message: \"constant step {k}\" }})"),
            3 => "label = `step-${acc}`".to_string(),
            4 => format!("marker = {k}"),
            _ => "acc = acc + marker".to_string(),
        };
        let _ = writeln!(body, "    {line}");
    }
    let mut source = String::new();
    for (name, default) in [
        ("result", "0"),
        ("acc", "1"),
        ("label", "\"\""),
        ("marker", "0"),
    ] {
        let _ = writeln!(
            source,
            "@description(\"Benchmark state\") @category(\"Benchmark\")\nlet {name} = {default}"
        );
    }
    let _ = write!(source, "\neventsSimple() {{\n{body}    result = acc\n}}\n");
    source
}

fn impure_mixed_expected(steps: usize) -> i64 {
    let (mut acc, mut marker) = (1_i64, 0_i64);
    for k in 0..steps as i64 {
        match k % 6 {
            0 => acc += k,
            1 => acc = acc * 3 % 1_000_003,
            4 => marker = k,
            5 => acc += marker,
            _ => {}
        }
    }
    acc
}

fn struct_fanout_source(consumers: usize) -> String {
    let mut body = String::new();
    for k in 0..consumers {
        let _ = writeln!(
            body,
            "    acc = int::add({{ integer1: acc, integer2: struct::get({{ struct: doc, field: \"f{k}\" }}).value }})"
        );
    }
    format!(
        "@description(\"Benchmark result\") @category(\"Benchmark\")\nlet result = 0\n\n\
         eventsGeneric fanout(doc: Struct) {{\n    let acc = 0\n{body}    result = acc\n}}\n"
    )
}

fn fanout_document() -> Value {
    let mut doc = json::Map::new();
    let embedding: Vec<f32> = (0..EMBEDDING_DIMS).map(|i| i as f32 * 0.001).collect();
    doc.insert("embedding".into(), json::json!(embedding));
    doc.insert("title".into(), json::json!("runtime p0 fan-out document"));
    for k in 0..FANOUT_FIELDS {
        doc.insert(format!("f{k}"), json::json!(k as i64 + 1));
    }
    json::json!({ "doc": Value::Object(doc) })
}

const SMALL_BYTES: usize = 4 * 1024;
const LARGE_BYTES: usize = 20 * 1024;

/// A 4 KiB buffer per iteration: text to bytes, base64 and back, sliced, measured.
fn bytes_small_source(n: usize) -> String {
    let text = "b".repeat(SMALL_BYTES);
    format!(
        "@description(\"Benchmark result\") @category(\"Benchmark\")\nlet result = 0\n\n\
         eventsSimple() {{\n    let i = 0\n    let total = 0\n    \
         while (control::whileLoop({{ condition: i < {n}, maxIter: {n} }})) {{\n        \
         total = total + bytes::length({{ bytes: bytes::slice({{ bytes: bytes::fromBase64({{ input: bytes::toBase64({{ input: bytes::fromText({{ text: \"{text}\" }}).bytes }}).output }}).output, start: 1 }}).result }}).length\n        \
         i = i + 1\n    }}\n    result = total\n}}\n"
    )
}

/// A push loop, then a get loop, after the run has made one buffer of `buffer` bytes: past
/// 16 KiB the run holds a byte store. The buffer is written to `result` first, because a
/// `let` of a pure expression is only evaluated where it is read.
fn array_after_bytes_source(n: usize, buffer: usize) -> String {
    let text = "b".repeat(buffer);
    format!(
        "@description(\"Benchmark result\") @category(\"Benchmark\")\nlet result = 0\n\
         @description(\"Array grown by push\") @category(\"Benchmark\")\nlet items: int[] = []\n\n\
         eventsSimple() {{\n    \
         result = bytes::length({{ bytes: bytes::fromText({{ text: \"{text}\" }}).bytes }}).length\n    \
         let i = 0\n    \
         while (control::whileLoop({{ condition: i < {n}, maxIter: {n} }})) {{\n        \
         items = array::push({{ arrayIn: items, value: i }})\n        \
         i = i + 1\n    }}\n    \
         let j = 0\n    let total = 0\n    \
         while (control::whileLoop({{ condition: j < {n}, maxIter: {n} }})) {{\n        \
         total = int::add({{ integer1: total, integer2: array::get({{ arrayIn: items, index: j }}).element }})\n        \
         j = j + 1\n    }}\n    \
         result = result + total + array::length({{ array: items }})\n}}\n"
    )
}

fn sum_mod7(n: usize) -> i64 {
    (0..n as i64).map(|v| v % 7).sum()
}

fn workloads() -> Vec<Workload> {
    let mut all = Vec::new();

    for n in [1_000, 10_000] {
        let expected = (0..n as i64).map(|i| i * i % 7).sum();
        all.push(workload("scalar_loop", "scalar_loop", n, expected));
    }
    for n in [1_000, 10_000] {
        let (mut x, mut hits) = (0.0_f64, 0_i64);
        for _ in 0..n {
            x = x * 0.5 + 1.25;
            hits += i64::from(x > 2.0);
        }
        all.push(workload("float_loop", "float_loop", n, hits));
    }
    for n in [1_000, 4_000] {
        all.push(workload("array_push_copy", "array_push_copy", n, n as i64));
    }
    for n in [1_000, 4_000, 16_000] {
        all.push(workload("array_push_ref", "array_push_ref", n, n as i64));
    }
    for n in [4_000, 16_000] {
        let values: Vec<i64> = (0..n as i64).map(|i| i * 7 % 1000).collect();
        let expected =
            3 * values.iter().sum::<i64>() + values.iter().filter(|v| *v % 2 == 0).count() as i64;
        all.push(workload("array_transform", "array_transform", n, expected));
    }
    for steps in [256, 1_024] {
        all.push(Workload {
            group: "impure_mixed",
            name: steps.to_string(),
            source: impure_mixed_source(steps),
            payload: None,
            expected: impure_mixed_expected(steps),
        });
    }
    for consumers in [1, 4, 16] {
        all.push(Workload {
            group: "struct_fanout",
            name: consumers.to_string(),
            source: struct_fanout_source(consumers),
            payload: Some(fanout_document()),
            expected: (1..=consumers as i64).sum(),
        });
    }
    for n in [1_000, 10_000] {
        let hits = (0..n).filter(|i| i % 16 == 3).count() as i64;
        all.push(workload("lance_db", "lance_db", n, n as i64 + hits));
    }
    all.push(workload(
        "df_aggregate",
        "df_aggregate",
        1_000_000,
        sum_mod7(1_000_000),
    ));
    for n in [100, 10_000, 100_000] {
        all.push(workload("df_rows", "df_rows", n, 2 * n as i64));
    }
    for n in [1_000, 10_000] {
        let expected = (0..n).filter(|v| v % 16 < 8).count() as i64;
        all.push(workload("arrow_to_lance", "arrow_to_lance", n, expected));
    }
    for n in [1_000, 10_000] {
        all.push(workload("lance_read", "lance_read", n, n as i64 + 16));
    }
    for n in [1_000, 10_000] {
        all.push(workload("lance_loop", "lance_loop", n, (0..n as i64).sum()));
    }
    for n in [100, 1_000] {
        all.push(Workload {
            group: "bytes_small",
            name: n.to_string(),
            source: bytes_small_source(n),
            payload: None,
            expected: (n * (SMALL_BYTES - 1)) as i64,
        });
    }
    for (store, buffer) in [("no_store", SMALL_BYTES), ("store", LARGE_BYTES)] {
        let n = 4_000;
        all.push(Workload {
            group: "array_after_bytes",
            name: format!("{store}/{n}"),
            source: array_after_bytes_source(n, buffer),
            payload: None,
            expected: (0..n as i64).sum::<i64>() + n as i64 + buffer as i64,
        });
    }

    all
}

struct Harness {
    state: Arc<FlowLikeState>,
    catalog_nodes: Vec<flow_like::flow::node::Node>,
    profile: Profile,
    callback: InterComCallback,
    _intercom: Arc<BufferedInterComHandler>,
    data_dir: PathBuf,
}

impl Harness {
    async fn new() -> Self {
        let data_dir =
            std::env::temp_dir().join(format!("flow-like-runtime-p0-{}", std::process::id()));
        std::fs::create_dir_all(&data_dir).expect("create runtime_p0 data dir");
        let store = LocalObjectStore::new(data_dir.clone()).expect("open runtime_p0 local store");
        let mut config = FlowLikeConfig::with_default_store(FlowLikeStore::Local(Arc::new(store)));
        let lance_root = data_dir.clone();
        config.register_build_project_database(Arc::new(move |path: Path| {
            connect_lance(lance_root.join(path.as_ref()).to_string_lossy().as_ref())
        }));

        let state = Arc::new(FlowLikeState::new(
            config,
            HTTPClient::new_without_refetch(),
        ));
        let catalog = flow_like_catalog::get_catalog();
        let catalog_nodes = catalog.iter().map(|logic| logic.get_node()).collect();
        state.node_registry.write().await.push_nodes(catalog);

        let intercom = BufferedInterComHandler::new(
            Arc::new(|_events| Box::pin(async { Ok(()) })),
            Some(100),
            Some(400),
            Some(true),
        );
        let callback = intercom.into_callback();

        Self {
            state,
            catalog_nodes,
            profile: Profile::default(),
            callback,
            _intercom: intercom,
            data_dir,
        }
    }

    async fn board(
        &self,
        workload: &Workload,
        log_level: LogLevel,
    ) -> (Arc<Board>, String, Vec<String>) {
        let mut board = Board::new_detached(
            Some(format!("runtime-p0-{}-{}", workload.group, workload.name)),
            Path::default(),
        );
        board.name = format!("Runtime P0 {} {}", workload.group, workload.name);
        board.log_level = log_level;

        let applied = apply_flowscript_to_board(
            &mut board,
            &workload.source,
            &self.catalog_nodes,
            self.state.clone(),
            None,
            false,
        )
        .await
        .unwrap_or_else(|error| {
            panic!(
                "apply runtime_p0 fixture {}/{}: {error:?}",
                workload.group, workload.name
            )
        });
        let diagnostics = applied
            .diagnostics
            .iter()
            .map(|diagnostic| format!("{diagnostic:?}"))
            .collect();

        let entry_id = board
            .nodes
            .values()
            .find(|node| node.start == Some(true))
            .map(|node| node.id.clone())
            .unwrap_or_default();

        (Arc::new(board), entry_id, diagnostics)
    }

    /// Compiled once per workload: hosts build every run from a cached template.
    async fn template(&self, board: Arc<Board>) -> Arc<CompiledRunTemplate> {
        let registry = self.state.node_registry.read().await.node_registry.clone();
        Arc::new(
            CompiledRunTemplate::from_board(board, registry.as_ref())
                .expect("compile runtime_p0 board"),
        )
    }

    async fn run(
        &self,
        template: &Arc<CompiledRunTemplate>,
        entry_id: &str,
        payload: Option<Value>,
    ) -> InternalRun {
        let payload = RunPayload {
            id: entry_id.to_string(),
            payload,
            runtime_variables: None,
            filter_secrets: Some(true),
        };
        InternalRun::from_template(
            "runtime-p0",
            template.clone(),
            None,
            &self.state,
            &self.profile,
            &payload,
            false,
            self.callback.clone(),
            None,
            None,
            HashMap::new(),
            None,
            None,
        )
        .await
        .expect("build runtime_p0 run")
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.data_dir);
    }
}

async fn result_variable(run: &InternalRun) -> Option<Value> {
    let variable = run
        .variables
        .lock()
        .await
        .values()
        .find(|variable| variable.name == "result")
        .map(|variable| variable.value.clone())?;
    let value = variable.lock().await.clone();
    Some(value)
}

async fn error_logs(run: &InternalRun) -> Vec<String> {
    let run = run.run.lock().await;
    run.traces
        .iter()
        .flat_map(|trace| trace.logs.iter())
        .filter(|log| log.log_level >= LogLevel::Error)
        .map(|log| log.message.clone())
        .collect()
}

fn node_histogram(board: &Board) -> String {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for node in board.nodes.values() {
        *counts.entry(node.name.as_str()).or_default() += 1;
    }
    let mut counts: Vec<_> = counts.into_iter().collect();
    counts.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    counts
        .iter()
        .map(|(name, count)| format!("{name}×{count}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn selected(workload: &Workload, filter: Option<&str>) -> bool {
    filter.is_none_or(|filter| format!("{}/{}", workload.group, workload.name).contains(filter))
}

fn validate(runtime: &tokio::runtime::Runtime) -> bool {
    let filter = std::env::var("RUNTIME_P0_FILTER").ok();
    runtime.block_on(async {
        let harness = Harness::new().await;
        let mut all_ok = true;
        println!(
            "{:<28} {:>6} {:>12} {:>16} {:>16}  status",
            "workload", "nodes", "run ms", "result", "expected"
        );
        for workload in workloads()
            .iter()
            .filter(|w| selected(w, filter.as_deref()))
        {
            let label = format!("{}/{}", workload.group, workload.name);
            let (board, entry_id, diagnostics) = harness.board(workload, LogLevel::Error).await;
            if !diagnostics.is_empty() || entry_id.is_empty() {
                all_ok = false;
                println!(
                    "{label:<28} FIXTURE DOES NOT APPLY (entry node found: {})",
                    !entry_id.is_empty()
                );
                for diagnostic in diagnostics {
                    println!("    {diagnostic}");
                }
                continue;
            }

            let node_count = board.nodes.len();
            if std::env::var_os("RUNTIME_P0_NODES").is_some() {
                println!("{label:<28} {}", node_histogram(&board));
            }
            let template = harness.template(board).await;
            let mut run = harness
                .run(&template, &entry_id, workload.payload.clone())
                .await;
            let started = Instant::now();
            run.execute(harness.state.clone()).await;
            let elapsed = started.elapsed();

            let status = run.run.lock().await.status.clone();
            let result = result_variable(&run).await;
            let actual = result.as_ref().and_then(Value::as_i64);
            let ok = matches!(status, RunStatus::Success) && actual == Some(workload.expected);
            all_ok &= ok;
            println!(
                "{label:<28} {node_count:>6} {:>12.2} {:>16} {:>16}  {status:?}{}",
                elapsed.as_secs_f64() * 1000.0,
                result
                    .map(|value| value.to_string())
                    .unwrap_or_else(|| "missing".into()),
                workload.expected,
                if ok { "" } else { "  MISMATCH" }
            );
            for log in error_logs(&run).await {
                println!("    error: {log}");
            }
        }
        all_ok
    })
}

fn bench_workload(
    group: &mut BenchmarkGroup<'_, WallTime>,
    runtime: &tokio::runtime::Runtime,
    harness: &Harness,
    workload: &Workload,
) {
    let (board, entry_id, diagnostics) = runtime.block_on(harness.board(workload, LogLevel::Fatal));
    assert!(
        diagnostics.is_empty() && !entry_id.is_empty(),
        "runtime_p0 fixture {}/{} does not apply: {diagnostics:#?}",
        workload.group,
        workload.name
    );

    let template = runtime.block_on(harness.template(board));
    group.bench_function(workload.name.as_str(), |bencher| {
        bencher.to_async(runtime).iter_custom(|iterations| {
            let template = template.clone();
            let entry_id = entry_id.clone();
            let payload = workload.payload.clone();
            async move {
                let mut measured = Duration::ZERO;
                for _ in 0..iterations {
                    let mut run = harness.run(&template, &entry_id, payload.clone()).await;
                    let started = Instant::now();
                    run.execute(harness.state.clone()).await;
                    measured += started.elapsed();
                }
                measured
            }
        });
    });
}

fn bench_workflows(criterion: &mut Criterion, runtime: &tokio::runtime::Runtime) {
    let harness = runtime.block_on(Harness::new());
    let workloads = workloads();
    let mut groups: Vec<&'static str> = workloads.iter().map(|w| w.group).collect();
    groups.dedup();

    for group_name in groups {
        let mut group = criterion.benchmark_group(format!("runtime_p0/{group_name}"));
        group.sample_size(10);
        group.warm_up_time(Duration::from_secs(1));
        group.measurement_time(Duration::from_secs(5));
        for workload in workloads.iter().filter(|w| w.group == group_name) {
            bench_workload(&mut group, runtime, &harness, workload);
        }
        group.finish();
    }
}

#[derive(serde::Deserialize)]
struct Vec3 {
    x: f64,
    y: f64,
    z: f64,
}

fn bench_values(criterion: &mut Criterion) {
    println!(
        "size_of: serde_json::Value = {} bytes, Arc<[f32]> = {} bytes",
        size_of::<Value>(),
        size_of::<Arc<[f32]>>()
    );

    let vec3 = json::json!({ "x": 1.0, "y": 2.0, "z": 3.0 });
    let embedding: Vec<f32> = (0..EMBEDDING_DIMS).map(|i| i as f32 * 0.001).collect();
    let embedding_value = json::json!(embedding);
    let embedding_arc: Arc<[f32]> = embedding.into();

    let mut group = criterion.benchmark_group("runtime_p0/value");
    group.bench_function("vec3_clone", |b| b.iter(|| black_box(&vec3).clone()));
    group.bench_function("vec3_clone_from_value", |b| {
        b.iter(|| {
            let v: Vec3 = json::from_value(black_box(&vec3).clone()).expect("vec3");
            black_box(v.x + v.y + v.z)
        })
    });
    group.bench_function("embedding_1536_clone", |b| {
        b.iter(|| black_box(&embedding_value).clone())
    });
    group.bench_function("embedding_1536_clone_from_value", |b| {
        b.iter(|| {
            let v: Vec<f32> =
                json::from_value(black_box(&embedding_value).clone()).expect("floats");
            black_box(v.len())
        })
    });
    group.bench_function("embedding_1536_arc_clone", |b| {
        b.iter(|| black_box(&embedding_arc).clone())
    });
    group.finish();
}

fn bench_level() -> LogLevel {
    match std::env::var("RUNTIME_P0_LEVEL").as_deref() {
        Ok("debug") => LogLevel::Debug,
        Ok("info") => LogLevel::Info,
        _ => LogLevel::Fatal,
    }
}

fn spin(runtime: &tokio::runtime::Runtime, seconds: u64) {
    let filter = std::env::var("RUNTIME_P0_FILTER").ok();
    runtime.block_on(async {
        let harness = Harness::new().await;
        let workload = workloads()
            .into_iter()
            .find(|w| selected(w, filter.as_deref()))
            .expect("a workload matches RUNTIME_P0_FILTER");
        let (board, entry_id, _) = harness.board(&workload, bench_level()).await;
        let template = harness.template(board).await;
        println!("spinning {}/{}", workload.group, workload.name);
        let started = Instant::now();
        let mut runs = 0u32;
        let mut phases = [Duration::ZERO; 3];
        while started.elapsed() < Duration::from_secs(seconds) {
            let begun = Instant::now();
            let mut run = harness
                .run(&template, &entry_id, workload.payload.clone())
                .await;
            let built = Instant::now();
            run.execute(harness.state.clone()).await;
            let executed = Instant::now();
            drop(run);
            phases[0] += built - begun;
            phases[1] += executed - built;
            phases[2] += executed.elapsed();
            runs += 1;
        }
        let [build, execute, teardown] = phases.map(|phase| phase.as_secs_f64() * 1e6 / runs as f64);
        println!(
            "{runs} runs; per run: build {build:.1} µs, execute {execute:.1} µs, drop {teardown:.1} µs"
        );
    });
}

async fn timed_run(
    harness: &Harness,
    template: &Arc<CompiledRunTemplate>,
    entry_id: &str,
    workload: &Workload,
    engine: ExecutionEngine,
) -> (Duration, bool) {
    let mut run = harness
        .run(template, entry_id, workload.payload.clone())
        .await;
    run.set_execution_engine(engine);
    let started = Instant::now();
    run.execute(harness.state.clone()).await;
    let elapsed = started.elapsed();
    let status = run.run.lock().await.status.clone();
    let actual = result_variable(&run).await.as_ref().and_then(Value::as_i64);
    (
        elapsed,
        matches!(status, RunStatus::Success) && actual == Some(workload.expected),
    )
}

fn median(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    values[values.len() / 2]
}

/// Both engines on every selected workload, interleaved so machine load hits them alike:
/// each round takes the median of three runs per engine, alternating which goes first.
fn compare_engines(runtime: &tokio::runtime::Runtime, rounds: usize) -> bool {
    let filter = std::env::var("RUNTIME_P0_FILTER").ok();
    let engines = [ExecutionEngine::Interpreter, ExecutionEngine::Plan];
    runtime.block_on(async {
        let harness = Harness::new().await;
        let level = bench_level();
        let mut all_ok = true;
        println!("log level {level:?}");
        println!(
            "{:<28} {:>14} {:>14} {:>12}",
            "workload", "interpreter ms", "plan ms", "plan/interp"
        );
        for workload in workloads()
            .iter()
            .filter(|w| selected(w, filter.as_deref()))
        {
            let label = format!("{}/{}", workload.group, workload.name);
            let (board, entry_id, _) = harness.board(workload, level).await;
            let template = harness.template(board).await;
            let mut ok = true;
            for engine in engines {
                ok &= timed_run(&harness, &template, &entry_id, workload, engine)
                    .await
                    .1;
            }
            let mut times = [Vec::new(), Vec::new()];
            let mut ratios = Vec::new();
            for round in 0..rounds {
                let mut medians = [0.0; 2];
                for slot in [round % 2, 1 - round % 2] {
                    let mut samples = Vec::new();
                    for _ in 0..3 {
                        let (elapsed, correct) =
                            timed_run(&harness, &template, &entry_id, workload, engines[slot])
                                .await;
                        ok &= correct;
                        samples.push(elapsed.as_secs_f64() * 1000.0);
                    }
                    medians[slot] = median(samples);
                    times[slot].push(medians[slot]);
                }
                ratios.push(medians[1] / medians[0]);
            }
            all_ok &= ok;
            let [interpreter, plan] = times;
            println!(
                "{label:<28} {:>14.3} {:>14.3} {:>12.3}{}",
                median(interpreter),
                median(plan),
                median(ratios),
                if ok { "" } else { "  MISMATCH" }
            );
        }
        all_ok
    })
}

fn main() {
    let runtime = tokio::runtime::Runtime::new().expect("tokio runtime");

    if let Some(rounds) = std::env::var("RUNTIME_P0_ENGINES")
        .ok()
        .and_then(|rounds| rounds.parse().ok())
    {
        let ok = compare_engines(&runtime, rounds);
        std::process::exit(if ok { 0 } else { 1 });
    }

    if let Some(seconds) = std::env::var("RUNTIME_P0_SPIN")
        .ok()
        .and_then(|seconds| seconds.parse().ok())
    {
        spin(&runtime, seconds);
        return;
    }

    if std::env::var_os("RUNTIME_P0_VALIDATE").is_some() {
        let ok = validate(&runtime);
        std::process::exit(if ok { 0 } else { 1 });
    }

    let mut criterion = Criterion::default().configure_from_args();
    bench_values(&mut criterion);
    bench_workflows(&mut criterion, &runtime);
    criterion.final_summary();
}
