use flow_like_wasix::{EXIT_TRAPPED, WasixRun, engine, run};

const REVERSE_WAT: &str = r#"
(module
  (import "wasi_snapshot_preview1" "fd_read"
    (func $fd_read (param i32 i32 i32 i32) (result i32)))
  (import "wasi_snapshot_preview1" "fd_write"
    (func $fd_write (param i32 i32 i32 i32) (result i32)))
  (memory (export "memory") 1)
  (data (i32.const 0) "\20\00\00\00\60\00\00\00")
  (data (i32.const 8) "\80\00\00\00\00\00\00\00")
  (func (export "_start")
    (local $n i32)
    (local $i i32)
    i32.const 0 i32.const 0 i32.const 1 i32.const 16
    call $fd_read drop
    i32.const 16 i32.load local.set $n
    block $done
      loop $copy
        local.get $i local.get $n i32.ge_u br_if $done
        i32.const 128 local.get $i i32.add
        i32.const 32 local.get $n i32.add i32.const 1 i32.sub local.get $i i32.sub
        i32.load8_u i32.store8
        local.get $i i32.const 1 i32.add local.set $i
        br $copy
      end
    end
    i32.const 12 local.get $n i32.store
    i32.const 1 i32.const 8 i32.const 1 i32.const 20
    call $fd_write drop))
"#;

const OUT_OF_BOUNDS_WAT: &str = r#"
(module
  (memory (export "memory") 1)
  (func (export "_start")
    i32.const 1000000 i32.load drop))
"#;

fn wasmtime_traps_out_of_bounds() {
    let engine = wasmtime::Engine::default();
    let bytes = wat::parse_str(OUT_OF_BOUNDS_WAT).unwrap();
    let module = wasmtime::Module::new(&engine, &bytes).unwrap();
    let mut store = wasmtime::Store::new(&engine, ());
    let instance = wasmtime::Instance::new(&mut store, &module, &[]).unwrap();
    let start = instance
        .get_typed_func::<(), ()>(&mut store, "_start")
        .unwrap();
    let error = start.call(&mut store, ()).unwrap_err();
    assert_eq!(
        error.downcast_ref::<wasmtime::Trap>(),
        Some(&wasmtime::Trap::MemoryOutOfBounds),
        "{error:?}"
    );
}

fn wasmer_traps_out_of_bounds(engine: &wasmer::Engine) {
    let bytes = wat::parse_str(OUT_OF_BOUNDS_WAT).unwrap();
    let output = run(
        engine,
        WasixRun {
            program: "oob",
            wasm: &bytes,
            args: Vec::new(),
            stdin: Vec::new(),
            mounts: Vec::new(),
        },
    )
    .unwrap();
    assert_eq!(
        output.exit_code(),
        Some(EXIT_TRAPPED),
        "{:?}",
        output.result
    );
}

fn wasmer_reverses_stdin(engine: &wasmer::Engine) {
    let bytes = wat::parse_str(REVERSE_WAT).unwrap();
    let output = run(
        engine,
        WasixRun {
            program: "reverse",
            wasm: &bytes,
            args: Vec::new(),
            stdin: b"racecar go zoom".to_vec(),
            mounts: Vec::new(),
        },
    )
    .unwrap();
    output.result.unwrap();
    assert_eq!(String::from_utf8_lossy(&output.stdout), "mooz og racecar");
}

#[test]
fn wasmer_and_wasmtime_share_one_process() {
    let engine = engine();
    wasmtime_traps_out_of_bounds();
    wasmer_traps_out_of_bounds(&engine);
    wasmtime_traps_out_of_bounds();
    wasmer_reverses_stdin(&engine);
    wasmer_traps_out_of_bounds(&engine);
    wasmtime_traps_out_of_bounds();
}

#[test]
fn engines_trap_concurrently() {
    let engine = engine();
    let threads: Vec<_> = (0..4)
        .map(|i| {
            let engine = engine.clone();
            std::thread::spawn(move || {
                for _ in 0..5 {
                    if i % 2 == 0 {
                        wasmtime_traps_out_of_bounds();
                    } else {
                        wasmer_traps_out_of_bounds(&engine);
                    }
                }
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
}
