#![cfg(feature = "execution")]

extern crate flow_like_runtime as flow_like;

use flow_like::flow::execution::resources::RunResources;
use flow_like_wasm::abi::WasmExecutionInput;
use flow_like_wasm::host_functions::HostState;
use flow_like_wasm::package_runtime::{package_runtime_key, PackageRuntime};
use flow_like_wasm::{LoadedWasm, WasmCapabilities, WasmConfig, WasmEngine, WasmSecurityConfig};
use serde_json::{json, Map};
use std::sync::Arc;
use std::time::Duration;

fn input(node: &str) -> WasmExecutionInput {
    WasmExecutionInput {
        inputs: Map::new(),
        node_id: node.to_string(),
        node_name: node.to_string(),
        run_id: "run".to_string(),
        app_id: "app".to_string(),
        board_id: "board".to_string(),
        user_id: "user".to_string(),
        stream_state: false,
        log_level: 1,
    }
}

async fn counter(engine: &WasmEngine) -> LoadedWasm {
    let result = r#"{"outputs":{"count":0},"activate_exec":[]}"#;
    let digit = 512 + result.find('0').unwrap();
    let wat = format!(
        r#"(module
            (memory (export "memory") 1)
            (global $count (mut i32) (i32.const 0))
            (data (i32.const 512) {result:?})
            (func (export "get_node") (result i64) i64.const 0)
            (func (export "run") (param i32 i32) (result i64)
                (local $spin i32)
                i32.const 100000 local.set $spin
                (loop $work
                    local.get $spin i32.const 1 i32.sub local.tee $spin br_if $work)
                global.get $count i32.const 1 i32.add global.set $count
                i32.const {digit} global.get $count i32.const 48 i32.add i32.store8
                i64.const {packed})
        )"#,
        packed = flow_like_wasm::WasmAbi::pack_ptr_len(512, result.len() as u32),
    );
    LoadedWasm::Module(
        engine
            .load_module(&wat::parse_str(wat).unwrap())
            .await
            .unwrap(),
    )
}

fn runtime(
    run: &RunResources,
    package: &str,
    loaded: &LoadedWasm,
    security: &WasmSecurityConfig,
) -> Arc<PackageRuntime> {
    let key = package_runtime_key(package, loaded.hash(), security, "user", false).unwrap();
    run.get_or_insert_with(key, || Arc::new(PackageRuntime::default()))
        .unwrap()
}

#[tokio::test]
async fn nodes_share_guest_memory_only_within_the_same_package_and_run() {
    let engine = WasmEngine::new(WasmConfig::development()).unwrap();
    let loaded = counter(&engine).await;
    let security = WasmSecurityConfig::default();
    let first_run = RunResources::default();
    let package = runtime(&first_run, "p2p", &loaded, &security);
    let second_node = runtime(&first_run, "p2p", &loaded, &security);
    assert!(Arc::ptr_eq(&package, &second_node));

    let first = package
        .call(
            &loaded,
            &engine,
            &security,
            HostState::with_security(&security),
            &input("start"),
        )
        .await
        .unwrap();
    let second = second_node
        .call(
            &loaded,
            &engine,
            &security,
            HostState::with_security(&security),
            &input("send"),
        )
        .await
        .unwrap();
    assert_eq!(first.result.outputs["count"], json!(1));
    assert_eq!(second.result.outputs["count"], json!(2));

    let other_package = runtime(&first_run, "signing", &loaded, &security);
    let isolated = other_package
        .call(
            &loaded,
            &engine,
            &security,
            HostState::with_security(&security),
            &input("sign"),
        )
        .await
        .unwrap();
    assert_eq!(isolated.result.outputs["count"], json!(1));

    let second_run = RunResources::default();
    let fresh = runtime(&second_run, "p2p", &loaded, &security);
    let isolated = fresh
        .call(
            &loaded,
            &engine,
            &security,
            HostState::with_security(&security),
            &input("start"),
        )
        .await
        .unwrap();
    assert_eq!(isolated.result.outputs["count"], json!(1));

    first_run.shutdown().await;
    assert!(package
        .call(
            &loaded,
            &engine,
            &security,
            HostState::with_security(&security),
            &input("send")
        )
        .await
        .is_err());
    assert!(first_run
        .get_or_insert_with("new", || Arc::new(PackageRuntime::default()))
        .is_err());
    second_run.shutdown().await;
}

#[tokio::test]
async fn each_call_gets_fresh_logs_and_a_full_fuel_budget() {
    let engine = WasmEngine::new(WasmConfig::development()).unwrap();
    let loaded = counter(&engine).await;
    let mut security = WasmSecurityConfig::default();
    security.limits.fuel_limit = 1_000_000;
    let run = RunResources::default();
    let package = runtime(&run, "counter", &loaded, &security);
    for index in 1..=5 {
        let host = HostState::with_security(&security);
        host.log(1, format!("call {index}"), None);
        let call = package
            .call(&loaded, &engine, &security, host, &input("count"))
            .await
            .unwrap();
        assert_eq!(call.result.outputs["count"], json!(index));
        assert_eq!(call.logs.len(), 1);
        assert_eq!(call.logs[0].message, format!("call {index}"));
    }
    run.shutdown().await;
}

#[test]
fn host_call_permissions_do_not_split_package_state_but_wasi_grants_do() {
    let first = WasmSecurityConfig {
        capabilities: WasmCapabilities::WEBSOCKET,
        ..Default::default()
    };
    let mut second = first.clone();
    second.capabilities |= WasmCapabilities::CACHE_ALL;
    let key = |security: &WasmSecurityConfig| {
        package_runtime_key("package", "hash", security, "user", false).unwrap()
    };
    assert_eq!(key(&first), key(&second));
    second.capabilities |= WasmCapabilities::TCP;
    assert_ne!(key(&first), key(&second));
    assert_ne!(
        key(&first),
        package_runtime_key("package", "new-hash", &first, "user", false).unwrap()
    );
    assert_ne!(
        key(&first),
        package_runtime_key("package", "hash", &first, "other-user", false).unwrap()
    );
    assert_ne!(
        key(&first),
        package_runtime_key("package", "hash", &first, "user", true).unwrap()
    );
}

#[tokio::test]
async fn scratch_reset_reclaims_abi_buffers_without_resetting_package_globals() {
    let engine = WasmEngine::new(WasmConfig::development()).unwrap();
    let result = r#"{"outputs":{"count":0}}"#;
    let digit = 512 + result.find('0').unwrap();
    let wat = format!(
        r#"(module
        (memory (export "memory") 1)
        (global $cursor (mut i32) (i32.const 2048))
        (global $count (mut i32) (i32.const 0))
        (data (i32.const 512) {result:?})
        (func (export "get_node") (result i64) i64.const 0)
        (func (export "reset_scratch") i32.const 2048 global.set $cursor)
        (func (export "alloc") (param $size i32) (result i32)
            (local $ptr i32)
            global.get $cursor local.tee $ptr local.get $size i32.add global.set $cursor
            global.get $cursor i32.const 4096 i32.gt_u if unreachable end
            local.get $ptr)
        (func (export "dealloc") (param i32 i32))
        (func (export "run") (param i32 i32) (result i64)
            global.get $count i32.const 1 i32.add global.set $count
            i32.const {digit} global.get $count i32.const 10 i32.rem_u i32.const 48 i32.add i32.store8
            i64.const {packed})
    )"#,
        packed = flow_like_wasm::WasmAbi::pack_ptr_len(512, result.len() as u32)
    );
    let loaded = LoadedWasm::Module(
        engine
            .load_module(&wat::parse_str(wat).unwrap())
            .await
            .unwrap(),
    );
    let security = WasmSecurityConfig::default();
    let run = RunResources::default();
    let package = runtime(&run, "scratch", &loaded, &security);
    for index in 1..=20 {
        let call = package
            .call(
                &loaded,
                &engine,
                &security,
                HostState::with_security(&security),
                &input("run"),
            )
            .await
            .unwrap();
        assert_eq!(call.result.outputs["count"], json!(index % 10));
    }
    run.shutdown().await;
}

#[tokio::test]
async fn modules_without_alloc_reuse_host_input_scratch_within_the_memory_limit() {
    let engine = WasmEngine::new(WasmConfig::development()).unwrap();
    let loaded = counter(&engine).await;
    let mut security = WasmSecurityConfig::default();
    security.limits.memory_limit = 2 * 65536;
    let run = RunResources::default();
    let package = runtime(&run, "scratch", &loaded, &security);
    // A full page of input fits in the second memory page. Reallocating on
    // every invocation would exceed the package limit on the second call.
    let mut call_input = input("run");
    call_input
        .inputs
        .insert("large".into(), json!("x".repeat(40_000)));
    for index in 1..=5 {
        let call = package
            .call(
                &loaded,
                &engine,
                &security,
                HostState::with_security(&security),
                &call_input,
            )
            .await
            .unwrap();
        assert_eq!(call.result.outputs["count"], json!(index));
    }
    run.shutdown().await;
}

#[tokio::test]
async fn traps_and_timeouts_invalidate_the_package_until_the_run_ends() {
    for body in ["unreachable", "(loop $forever br $forever)"] {
        let engine = WasmEngine::new(WasmConfig::development()).unwrap();
        let bytes = wat::parse_str(format!(
            r#"(module
            (memory (export "memory") 1)
            (func (export "get_node") (result i64) i64.const 0)
            (func (export "run") (param i32 i32) (result i64) {body} i64.const 0)
        )"#
        ))
        .unwrap();
        let loaded = LoadedWasm::Module(engine.load_module(&bytes).await.unwrap());
        let mut security = WasmSecurityConfig::default();
        security.limits.timeout = Duration::from_millis(50);
        let run = RunResources::default();
        let package = runtime(&run, "broken", &loaded, &security);
        let result = tokio::time::timeout(
            Duration::from_secs(2),
            package.call(
                &loaded,
                &engine,
                &security,
                HostState::with_security(&security),
                &input("run"),
            ),
        )
        .await
        .unwrap();
        assert!(result.is_err());
        assert!(package
            .call(
                &loaded,
                &engine,
                &security,
                HostState::with_security(&security),
                &input("retry")
            )
            .await
            .unwrap_err()
            .to_string()
            .contains("closed"));
        run.shutdown().await;
    }
}

#[tokio::test]
async fn run_shutdown_interrupts_guest_code_and_prevents_reentry() {
    let engine = Arc::new(WasmEngine::new(WasmConfig::development()).unwrap());
    let bytes = wat::parse_str(
        r#"(module
        (memory (export "memory") 1)
        (func (export "get_node") (result i64) i64.const 0)
        (func (export "run") (param i32 i32) (result i64)
            (loop $forever br $forever) i64.const 0)
    )"#,
    )
    .unwrap();
    let loaded = LoadedWasm::Module(engine.load_module(&bytes).await.unwrap());
    let mut security = WasmSecurityConfig::default();
    security.limits.fuel_limit = u64::MAX;
    let run = RunResources::default();
    let package = runtime(&run, "busy", &loaded, &security);
    let task = tokio::spawn({
        let package = package.clone();
        let loaded = loaded.clone();
        let engine = engine.clone();
        let security = security.clone();
        async move {
            package
                .call(
                    &loaded,
                    &engine,
                    &security,
                    HostState::with_security(&security),
                    &input("busy"),
                )
                .await
        }
    });
    tokio::task::yield_now().await;
    tokio::time::timeout(Duration::from_secs(2), run.shutdown())
        .await
        .unwrap();
    assert!(tokio::time::timeout(Duration::from_secs(2), task)
        .await
        .unwrap()
        .unwrap()
        .is_err());
    assert!(package
        .call(
            &loaded,
            &engine,
            &security,
            HostState::with_security(&security),
            &input("retry")
        )
        .await
        .is_err());
}

async fn busy_loop(engine: &WasmEngine, iterations: u32) -> LoadedWasm {
    let bytes = wat::parse_str(format!(
        r#"(module
        (memory (export "memory") 1)
        (func (export "get_node") (result i64) i64.const 0)
        (func (export "run") (param i32 i32) (result i64)
            (local $i i32)
            (loop $again
                (local.set $i (i32.add (local.get $i) (i32.const 1)))
                (br_if $again (i32.lt_u (local.get $i) (i32.const {iterations}))))
            i64.const 0)
    )"#
    ))
    .unwrap();
    LoadedWasm::Module(engine.load_module(&bytes).await.unwrap())
}

#[tokio::test]
async fn the_fuel_limit_decides_whether_a_cpu_bound_call_finishes() {
    let engine = WasmEngine::new(WasmConfig::development()).unwrap();
    // About 5 fuel per iteration: ~5e6 in total.
    let loaded = busy_loop(&engine, 1_000_000).await;
    for (fuel, finishes) in [(500_000_u64, false), (50_000_000, true)] {
        let mut security = WasmSecurityConfig::default();
        security.limits.fuel_limit = fuel;
        let run = RunResources::default();
        let package = runtime(&run, "busy-finite", &loaded, &security);
        let result = package
            .call(
                &loaded,
                &engine,
                &security,
                HostState::with_security(&security),
                &input("run"),
            )
            .await;
        // The stub guest returns no JSON, so a loop that finishes still ends in a result error;
        // what matters is whether fuel ran out on the way.
        let error = result.unwrap_err().to_string().to_lowercase();
        assert_eq!(
            error.contains("invalid json"),
            finishes,
            "fuel {fuel}: {error}"
        );
        run.shutdown().await;
    }
}

#[tokio::test]
async fn the_wall_clock_timeout_stops_a_cpu_bound_call_with_a_huge_fuel_budget() {
    let engine = WasmEngine::new(WasmConfig::development()).unwrap();
    let loaded = busy_loop(&engine, u32::MAX).await;
    let mut security = WasmSecurityConfig::default();
    security.limits.fuel_limit = u64::MAX;
    security.limits.timeout = Duration::from_millis(100);
    let run = RunResources::default();
    let package = runtime(&run, "busy-timeout", &loaded, &security);
    let error = tokio::time::timeout(
        Duration::from_secs(5),
        package.call(
            &loaded,
            &engine,
            &security,
            HostState::with_security(&security),
            &input("run"),
        ),
    )
    .await
    .expect("the timeout must fire")
    .unwrap_err()
    .to_string()
    .to_lowercase();
    assert!(
        error.contains("timeout") || error.contains("timed out"),
        "{error}"
    );
    assert!(!error.contains("invalid json"), "{error}");
    run.shutdown().await;
}
