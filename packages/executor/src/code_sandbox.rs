pub use flow_like_catalog_code_interpreter::sandbox::wasix::{WasixHost, PREBUILT_DIR_ENV};
pub use flow_like_catalog_code_interpreter::sandbox::{
    shared_runtime, Language, LanguageInfo, NetworkPolicy, SandboxFile, SandboxLimits,
    SandboxRequest, SandboxResponse, SandboxRuntime, SandboxStatus,
};

const PREPARE_SANDBOX: &str = "prepare-sandbox";

/// For an executor started as `<binary> prepare-sandbox <dir>` while its image is built: fills
/// `dir` with the sandbox's packages, Python library layer and the core's compiled modules, for
/// the image to carry and name in [`PREBUILT_DIR_ENV`]. `None` for any other invocation. Every executor
/// binary calls this first and returns its result.
pub async fn prepare_sandbox_if_asked() -> Option<flow_like_types::Result<()>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [command, dir] = args.as_slice() else {
        return None;
    };
    if command != PREPARE_SANDBOX {
        return None;
    }
    let started = std::time::Instant::now();
    Some(WasixHost::new(dir).prepare().await.map(|prepared| {
        println!(
            "Prepared the code sandbox in {dir} in {:?}: {} compiled modules, {} MB",
            started.elapsed(),
            prepared.modules,
            prepared.module_bytes / 1_000_000
        );
    }))
}
