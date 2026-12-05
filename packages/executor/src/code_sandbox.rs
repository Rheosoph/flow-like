pub use flow_like_catalog_code_interpreter::sandbox::wasix::{WasixHost, PREBUILT_DIR_ENV};
pub use flow_like_catalog_code_interpreter::sandbox::{
    shared_runtime, Language, LanguageInfo, NetworkPolicy, SandboxFile, SandboxLimits,
    SandboxRequest, SandboxResponse, SandboxRuntime, SandboxStatus,
};

/// `<executor> prepare-sandbox <dir>`: run while building an executor image, instead of serving.
pub const PREPARE_SANDBOX: &str = "prepare-sandbox";

/// The directory to prepare when `args` (without the program name) ask for it.
pub fn prepare_sandbox_dir(args: &[String]) -> Option<&str> {
    match args {
        [command, dir] if command == PREPARE_SANDBOX => Some(dir),
        _ => None,
    }
}

/// Fills `dir` with the sandbox's packages, Python library layer and compiled modules, for an
/// image to carry and name in [`PREBUILT_DIR_ENV`].
pub async fn prepare_sandbox(dir: &str) -> flow_like_types::Result<()> {
    let started = std::time::Instant::now();
    let compiled = WasixHost::new(dir).prepare().await?;
    println!(
        "Prepared the code sandbox in {dir}: {} programs and {} libraries compiled in {:?}",
        compiled.programs,
        compiled.libraries,
        started.elapsed()
    );
    Ok(())
}
