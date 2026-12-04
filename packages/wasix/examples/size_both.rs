//! Links Wasmtime and the Wasmer/WASIX stack, so its size minus `size_wasmtime` is what Wasmer
//! adds to a host that already embeds Wasmtime.

use std::path::PathBuf;

use flow_like_wasix::{CommandRun, PinnedPackage, Toolbox, engine, run_command};

fn main() {
    let mut args = std::env::args().skip(1);
    let module = args
        .next()
        .expect("usage: size_both <module.wasm> <bash.webc>");
    let bash = PathBuf::from(
        args.next()
            .expect("usage: size_both <module.wasm> <bash.webc>"),
    );

    let wasmtime_engine = wasmtime::Engine::default();
    let compiled = wasmtime::Module::from_file(&wasmtime_engine, &module).unwrap();
    let mut store = wasmtime::Store::new(&wasmtime_engine, ());
    let instance = wasmtime::Instance::new(&mut store, &compiled, &[]).unwrap();
    let start = instance
        .get_typed_func::<(), ()>(&mut store, "_start")
        .unwrap();
    println!("{:?}", start.call(&mut store, ()));

    let tokio = tokio::runtime::Runtime::new().unwrap();
    let toolbox = tokio
        .block_on(Toolbox::load(
            engine(),
            tokio.handle().clone(),
            &[PinnedPackage {
                name: "wasmer/bash".into(),
                version: "1.0.25".into(),
                path: bash,
            }],
        ))
        .unwrap();
    let _entered = tokio.enter();
    let output = run_command(
        &toolbox,
        CommandRun {
            command: "bash",
            args: vec!["-c".into(), "echo ok".into()],
            env: Vec::new(),
            stdin: Vec::new(),
            mounts: Vec::new(),
        },
    )
    .unwrap();
    println!("{}", String::from_utf8_lossy(&output.stdout));
}
