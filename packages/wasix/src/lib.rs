mod toolbox;

use std::io::{Read, Write};
use std::sync::Arc;

use anyhow::{Context, Result};
use virtual_fs::FileSystem;
use wasmer::{Engine, Module};
use wasmer_types::ModuleHash;
use wasmer_wasix::runners::wasi::{RuntimeOrEngine, WasiRunner};
use wasmer_wasix::{Pipe, WasiRuntimeError};

pub use toolbox::{PinnedPackage, Toolbox};

pub type Mount = (String, Arc<dyn FileSystem + Send + Sync>);

pub struct WasixRun<'a> {
    pub program: &'a str,
    pub wasm: &'a [u8],
    pub args: Vec<String>,
    pub stdin: Vec<u8>,
    pub mounts: Vec<Mount>,
}

pub struct CommandRun<'a> {
    pub command: &'a str,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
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

struct Captured {
    stdout: Pipe,
    stderr: Pipe,
}

impl Captured {
    fn attach(runner: &mut WasiRunner, stdin: &[u8]) -> Result<Self> {
        let (mut stdin_sender, stdin_reader) = Pipe::channel();
        let (stdout_sender, stdout) = Pipe::channel();
        let (stderr_sender, stderr) = Pipe::channel();
        stdin_sender.write_all(stdin)?;
        drop(stdin_sender);
        runner
            .with_stdin(Box::new(stdin_reader))
            .with_stdout(Box::new(stdout_sender))
            .with_stderr(Box::new(stderr_sender));
        Ok(Self { stdout, stderr })
    }

    fn collect(mut self, result: Result<()>) -> Result<WasixOutput> {
        let mut stdout = Vec::new();
        self.stdout.read_to_end(&mut stdout)?;
        let mut stderr = Vec::new();
        self.stderr.read_to_end(&mut stderr)?;
        Ok(WasixOutput {
            stdout,
            stderr,
            result,
        })
    }
}

/// Runs one WASI/WASIX module to completion. Blocks the calling thread.
pub fn run(engine: &Engine, run: WasixRun<'_>) -> Result<WasixOutput> {
    let module = Module::new(engine, run.wasm)
        .with_context(|| format!("Compiling '{}' failed", run.program))?;
    let mut runner = WasiRunner::new();
    runner.with_args(run.args);
    for (path, fs) in run.mounts {
        runner.with_mount(path, fs);
    }
    let captured = Captured::attach(&mut runner, &run.stdin)?;
    let result = runner.run_wasm(
        RuntimeOrEngine::Engine(engine.clone()),
        run.program,
        module,
        ModuleHash::new(run.wasm),
    );
    drop(runner);
    captured.collect(result)
}

/// Runs a toolbox command with every toolbox package on its `PATH`. Blocks the calling thread,
/// which must not be inside an async task.
pub fn run_command(toolbox: &Toolbox, run: CommandRun<'_>) -> Result<WasixOutput> {
    let package = toolbox
        .provider(run.command)
        .with_context(|| format!("No toolbox package provides '{}'", run.command))?;
    let mut runner = WasiRunner::new();
    runner
        .with_args(run.args)
        .with_envs(run.env)
        .with_injected_packages(toolbox.packages.iter().cloned());
    for (path, fs) in run.mounts {
        runner.with_mount(path, fs);
    }
    let captured = Captured::attach(&mut runner, &run.stdin)?;
    let result = runner.run_command(
        run.command,
        package,
        RuntimeOrEngine::Runtime(toolbox.runtime.clone()),
    );
    drop(runner);
    captured.collect(result)
}
