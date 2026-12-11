//! Size baseline: a binary that links only Wasmtime. Compare with `size_both`.

fn main() {
    let path = std::env::args()
        .nth(1)
        .expect("usage: size_wasmtime <module.wasm>");
    let engine = wasmtime::Engine::default();
    let module = wasmtime::Module::from_file(&engine, path).unwrap();
    let mut store = wasmtime::Store::new(&engine, ());
    let instance = wasmtime::Instance::new(&mut store, &module, &[]).unwrap();
    let start = instance
        .get_typed_func::<(), ()>(&mut store, "_start")
        .unwrap();
    println!("{:?}", start.call(&mut store, ()));
}
