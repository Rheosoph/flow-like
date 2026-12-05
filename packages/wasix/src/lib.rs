//! A WASIX sandbox on Wasmer: pinned packages (Python, bash, coreutils, …) loaded offline,
//! runs with their own mounts, network policy, memory cap, wall time and capped output.
//!
//! Only the executor and the desktop link this crate; API products must never
//! (`tools/check-feature-boundaries.sh`, `api-runtime` and `api-bot-tools`).

mod cache;
mod capture;
mod egress;
mod layer;
mod limits;
mod runtime;
mod sandbox;
mod toolbox;
pub mod workspace;

use std::io::{Read, Write};
use std::sync::Arc;

use anyhow::{Context, Result};
use virtual_fs::FileSystem;
use wasmer::{Engine, Module};
use wasmer_types::ModuleHash;
use wasmer_wasix::runners::wasi::{RuntimeOrEngine, WasiRunner};
use wasmer_wasix::{Pipe, WasiRuntimeError};

pub use egress::EgressPolicy;
pub use layer::Layer;
pub use limits::FsBudget;
pub use sandbox::{Precompiled, Sandbox, SandboxConfig, SandboxOutput, SandboxRun};
pub use toolbox::PinnedPackage;
pub use virtual_fs;
pub use virtual_fs::limiter::DynFsMemoryLimiter;

pub type Mount = (String, Arc<dyn FileSystem + Send + Sync>);

pub struct WasixRun<'a> {
    pub program: &'a str,
    pub wasm: &'a [u8],
    pub args: Vec<String>,
    pub stdin: Vec<u8>,
    pub mounts: Vec<Mount>,
}

pub struct WasixOutput {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub result: Result<()>,
}

/// The exit code WASIX records when the main process traps (`Errno::Noexec`).
pub const EXIT_TRAPPED: i32 = 45;

impl WasixOutput {
    pub fn exit_code(&self) -> Option<i32> {
        match &self.result {
            Ok(()) => Some(0),
            Err(error) => error
                .downcast_ref::<WasiRuntimeError>()
                .and_then(WasiRuntimeError::as_exit_code)
                .map(|code| code.raw()),
        }
    }
}

pub fn engine() -> Engine {
    Engine::default()
}

/// Runs one raw WASI/WASIX module to completion on `engine`. Blocks the calling thread.
pub fn run(engine: &Engine, run: WasixRun<'_>) -> Result<WasixOutput> {
    let module = Module::new(engine, run.wasm)
        .with_context(|| format!("Compiling '{}' failed", run.program))?;
    let (mut stdin_sender, stdin_reader) = Pipe::channel();
    let (stdout_sender, mut stdout) = Pipe::channel();
    let (stderr_sender, mut stderr) = Pipe::channel();
    stdin_sender.write_all(&run.stdin)?;
    drop(stdin_sender);
    let mut runner = WasiRunner::new();
    runner
        .with_args(run.args)
        .with_stdin(Box::new(stdin_reader))
        .with_stdout(Box::new(stdout_sender))
        .with_stderr(Box::new(stderr_sender));
    for (path, fs) in run.mounts {
        runner.with_mount(path, fs);
    }
    let result = runner.run_wasm(
        RuntimeOrEngine::Engine(engine.clone()),
        run.program,
        module,
        ModuleHash::new(run.wasm),
    );
    drop(runner);
    let mut stdout_bytes = Vec::new();
    stdout.read_to_end(&mut stdout_bytes)?;
    let mut stderr_bytes = Vec::new();
    stderr.read_to_end(&mut stderr_bytes)?;
    Ok(WasixOutput {
        stdout: stdout_bytes,
        stderr: stderr_bytes,
        result,
    })
}
