//! Links Wasmtime and the Wasmer/WASIX stack, so its size minus `size_wasmtime` is what Wasmer
//! adds to a host that already embeds Wasmtime.

use std::path::PathBuf;
use std::time::Duration;

use flow_like_wasix::{PinnedPackage, Sandbox, SandboxConfig, SandboxRun};

const USAGE: &str = "usage: size_both <module.wasm> <bash.webc>";

fn main() {
    let mut args = std::env::args().skip(1);
    let module = args.next().expect(USAGE);
    let bash = PathBuf::from(args.next().expect(USAGE));

    let wasmtime_engine = wasmtime::Engine::default();
    let compiled = wasmtime::Module::from_file(&wasmtime_engine, &module).unwrap();
    let mut store = wasmtime::Store::new(&wasmtime_engine, ());
    let instance = wasmtime::Instance::new(&mut store, &compiled, &[]).unwrap();
    let start = instance
        .get_typed_func::<(), ()>(&mut store, "_start")
        .unwrap();
    println!("{:?}", start.call(&mut store, ()));

    let tokio = tokio::runtime::Runtime::new().unwrap();
    let output = tokio.block_on(async {
        let pinned = [PinnedPackage {
            name: "wasmer/bash".into(),
            version: "1.0.25".into(),
            path: bash,
        }];
        let config = SandboxConfig {
            memory_bytes: 256 * 1024 * 1024,
            cache_dir: None,
            prebuilt_cache_dir: None,
        };
        let sandbox = Sandbox::load(&pinned, config).await.unwrap();
        let run = SandboxRun {
            command: "bash".into(),
            args: vec!["-c".into(), "echo ok".into()],
            env: Vec::new(),
            cwd: None,
            stdin: Vec::new(),
            mounts: Vec::new(),
            egress: None,
            wall_time: Duration::from_secs(10),
            output_bytes: 1024,
            fs_budget: flow_like_wasix::FsBudget::shared(1 << 20),
        };
        sandbox.run(run, &|| false).await
    });
    println!("{}", String::from_utf8_lossy(&output.stdout));
}
