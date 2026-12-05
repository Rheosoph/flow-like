use std::borrow::Cow;
use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use shared_buffer::OwnedBuffer;
use tokio::runtime::Handle;
use virtual_fs::{FileSystem, RootFileSystemBuilder};
use wasmer::Engine;
use wasmer::sys::NativeEngineExt;
use wasmer_types::ModuleHash;
use wasmer_wasix::bin_factory::{BinaryPackage, spawn_exec};
use wasmer_wasix::fs::WasiFsRoot;
use wasmer_wasix::runners::wasi::{PackageOrHash, RuntimeOrEngine, WasiRunner};
use wasmer_wasix::runtime::ModuleInput;
use wasmer_wasix::runtime::module_cache::HashedModuleData;
use wasmer_wasix::runtime::task_manager::tokio::TokioTaskManager;
use wasmer_wasix::virtual_net::DynVirtualNetworking;
use wasmer_wasix::wasmer_wasix_types::wasi::{Errno, ExitCode};
use wasmer_wasix::{
    Pipe, PluggableRuntime, Runtime, UnsupportedVirtualNetworking, WasiEnv, WasiProcess,
};
use webc::metadata::annotations::Wasi;

use crate::cache::module_cache;
use crate::capture::Capture;
use crate::egress::{EgressNetworking, EgressPolicy};
use crate::limits::MemoryCap;
use crate::runtime::RunRuntime;
use crate::toolbox::{PinnedPackage, local};
use crate::workspace::read_file;
use crate::{DynFsMemoryLimiter, Layer, Mount};

/// How long output pipes and a terminated process get to wind down.
const GRACE: Duration = Duration::from_secs(2);
const CANCEL_POLL: Duration = Duration::from_millis(200);

#[derive(Debug, Clone)]
pub struct SandboxConfig {
    /// Every linear memory of every process is capped at this.
    pub memory_bytes: usize,
    /// Compiled modules are kept here across processes; `None` keeps them in memory only.
    pub cache_dir: Option<PathBuf>,
    /// Modules compiled ahead of time by [`Sandbox::precompile`] into another host's
    /// `cache_dir`, e.g. one an image carries. Read before `cache_dir`, never written.
    pub prebuilt_cache_dir: Option<PathBuf>,
}

/// What [`Sandbox::precompile`] compiled.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Precompiled {
    pub programs: usize,
    pub libraries: usize,
}

pub struct SandboxRun {
    pub command: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    /// The working directory inside the sandbox.
    pub cwd: Option<String>,
    pub stdin: Vec<u8>,
    pub mounts: Vec<Mount>,
    /// `None`: no network at all.
    pub egress: Option<EgressPolicy>,
    pub wall_time: Duration,
    /// Per stream; the start and the end are kept.
    pub output_bytes: usize,
    /// Shared with the run's mounts (see [`crate::FsBudget`]); also caps `/tmp` and the writable
    /// layers over the packages.
    pub fs_budget: DynFsMemoryLimiter,
}

#[derive(Debug, Default)]
pub struct SandboxOutput {
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub cancelled: bool,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub stdout_omitted: u64,
    pub stderr_omitted: u64,
    /// The process never started; nothing ran.
    pub start_error: Option<String>,
    /// The process ended without an exit code, e.g. a trap.
    pub error: Option<String>,
    pub duration: Duration,
}

/// Pinned WASIX packages on one engine. Each run is a fresh process tree that sees only its
/// mounts, its own network policy and the packages' commands on its `PATH`.
pub struct Sandbox {
    base: Arc<PluggableRuntime>,
    packages: Vec<BinaryPackage>,
}

enum Ending {
    Finished(Result<ExitCode, String>),
    TimedOut,
    Cancelled,
}

impl Sandbox {
    /// Loads `pinned` without any network access. Must be called inside a Tokio runtime,
    /// which then also runs the sandbox's processes.
    pub async fn load(pinned: &[PinnedPackage], config: SandboxConfig) -> Result<Self> {
        let tasks = Arc::new(TokioTaskManager::new(Handle::current()));
        let mut engine = Engine::default();
        engine.set_tunables(MemoryCap::new(config.memory_bytes));
        let (loader, source, roots) = local(pinned)?;

        let mut runtime = PluggableRuntime::new(tasks.clone());
        runtime
            .set_engine(engine)
            .set_source(source)
            .set_package_loader(loader)
            .set_networking_implementation(UnsupportedVirtualNetworking::default());
        runtime.set_module_cache(module_cache(
            config.prebuilt_cache_dir.as_ref(),
            config.cache_dir.as_ref(),
            tasks,
        ));
        let base = Arc::new(runtime);

        let mut packages = Vec::with_capacity(roots.len());
        for container in &roots {
            packages.push(BinaryPackage::from_webc(container, &*base).await?);
        }
        Ok(Self { base, packages })
    }

    /// Compiles what runs would otherwise compile on first use: every program of the packages
    /// and every WebAssembly library (`.so`) in them and in `layers`. Lands in the cache
    /// directory, if there is one.
    pub async fn precompile(&self, layers: &[&Layer]) -> Result<Precompiled> {
        let mut seen = HashSet::new();
        let mut done = Precompiled::default();
        for package in &self.packages {
            for command in &package.commands {
                if seen.insert(*command.hash()) {
                    self.base
                        .resolve_module(ModuleInput::Command(Cow::Borrowed(command)), None, None)
                        .await
                        .with_context(|| format!("Compiling '{}' failed", command.name()))?;
                    done.programs += 1;
                }
            }
            for (path, wasm) in package_libraries(package).await? {
                if self.compile_library(&mut seen, &path, wasm).await? {
                    done.libraries += 1;
                }
            }
        }
        for layer in layers {
            for (path, wasm) in layer.files() {
                if is_library(path) && self.compile_library(&mut seen, path, wasm.clone()).await? {
                    done.libraries += 1;
                }
            }
        }
        Ok(done)
    }

    async fn compile_library(
        &self,
        seen: &mut HashSet<ModuleHash>,
        path: &Path,
        wasm: OwnedBuffer,
    ) -> Result<bool> {
        if !wasm.starts_with(WASM_MAGIC) {
            return Ok(false);
        }
        let module = HashedModuleData::new(wasm);
        if !seen.insert(*module.hash()) {
            return Ok(false);
        }
        self.base
            .resolve_module(ModuleInput::Hashed(Cow::Owned(module)), None, None)
            .await
            .with_context(|| format!("Compiling '{}' failed", path.display()))?;
        Ok(true)
    }

    /// Every command a run can start, sorted.
    pub fn commands(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .packages
            .iter()
            .flat_map(|package| package.commands.iter().map(|cmd| cmd.name().to_string()))
            .collect();
        names.sort();
        names.dedup();
        names
    }

    pub fn provides(&self, command: &str) -> bool {
        self.provider(command).is_some()
    }

    fn provider(&self, command: &str) -> Option<&BinaryPackage> {
        self.packages
            .iter()
            .find(|package| package.get_command(command).is_some())
    }

    pub async fn run(
        &self,
        run: SandboxRun,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> SandboxOutput {
        let started = Instant::now();
        let mut output = self
            .run_inner(run, cancelled)
            .await
            .unwrap_or_else(|error| SandboxOutput {
                start_error: Some(format!("{error:#}")),
                ..SandboxOutput::default()
            });
        output.duration = started.elapsed();
        output
    }

    async fn run_inner(
        &self,
        run: SandboxRun,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<SandboxOutput> {
        let package = self.provider(&run.command).with_context(|| {
            format!(
                "'{}' is not available in the sandbox. Available: {}",
                run.command,
                self.commands().join(", ")
            )
        })?;
        let networking: DynVirtualNetworking = match run.egress {
            Some(policy) => Arc::new(EgressNetworking::new(policy)),
            None => Arc::new(UnsupportedVirtualNetworking::default()),
        };
        let runtime = Arc::new(RunRuntime::new(self.base.clone(), networking));

        let (mut stdin_sender, stdin_reader) = Pipe::channel();
        let (stdout_sender, stdout_reader) = Pipe::channel();
        let (stderr_sender, stderr_reader) = Pipe::channel();
        stdin_sender.write_all(&run.stdin)?;
        drop(stdin_sender);
        let stdout = Capture::start(stdout_reader, run.output_bytes);
        let stderr = Capture::start(stderr_reader, run.output_bytes);

        let mut runner = WasiRunner::new();
        runner
            .with_args(run.args)
            .with_envs(run.env)
            .with_injected_packages(self.packages.iter().cloned())
            .with_stdin(Box::new(stdin_reader))
            .with_stdout(Box::new(stdout_sender))
            .with_stderr(Box::new(stderr_sender));
        if let Some(cwd) = run.cwd {
            runner.with_current_dir(cwd);
        }
        let root = root_fs(&run.mounts, run.fs_budget);
        for (path, fs) in run.mounts {
            runner.with_mount(path, fs);
        }
        let env = prepare(&runner, package, &run.command, runtime.clone(), root)?;
        drop(runner);
        let process: WasiProcess = env.process.clone();
        let spawn_runtime = env.runtime.clone();
        let mut handle = spawn_exec(package.clone().into(), &run.command, env, &spawn_runtime)
            .await
            .with_context(|| format!("Starting '{}' failed", run.command))?;

        let deadline = tokio::time::sleep(run.wall_time);
        tokio::pin!(deadline);
        let mut poll = tokio::time::interval(CANCEL_POLL);
        let ending = loop {
            tokio::select! {
                finished = handle.wait_finished() => {
                    break Ending::Finished(finished.map_err(|error| error.to_string()));
                }
                _ = &mut deadline => break Ending::TimedOut,
                _ = poll.tick() => if cancelled() { break Ending::Cancelled },
            }
        };
        if !matches!(ending, Ending::Finished(_)) {
            runtime.interrupt_all();
            let code = if matches!(ending, Ending::TimedOut) {
                Errno::Timedout
            } else {
                Errno::Canceled
            };
            process.terminate(ExitCode::from(code));
            let _ = tokio::time::timeout(GRACE, handle.wait_finished()).await;
        }

        let stdout = stdout.finish(GRACE).await;
        let stderr = stderr.finish(GRACE).await;
        let mut output = SandboxOutput {
            stdout: stdout.bytes,
            stderr: stderr.bytes,
            stdout_omitted: stdout.omitted,
            stderr_omitted: stderr.omitted,
            ..SandboxOutput::default()
        };
        match ending {
            Ending::Finished(Ok(code)) => output.exit_code = Some(code.raw()),
            Ending::Finished(Err(error)) => output.error = Some(error),
            Ending::TimedOut => output.timed_out = true,
            Ending::Cancelled => output.cancelled = true,
        }
        Ok(output)
    }
}

const WASM_MAGIC: &[u8] = b"\0asm";

fn is_library(path: &Path) -> bool {
    path.extension().is_some_and(|extension| extension == "so")
}

/// The `.so` files a package carries in its own filesystems.
async fn package_libraries(package: &BinaryPackage) -> Result<Vec<(PathBuf, OwnedBuffer)>> {
    let Some(mounts) = &package.package_mounts else {
        return Ok(Vec::new());
    };
    let filesystems = mounts
        .root_layer
        .iter()
        .chain(mounts.mounts.iter().map(|mount| &mount.fs));
    let mut libraries = Vec::new();
    for fs in filesystems {
        let mut pending = vec![PathBuf::from("/")];
        while let Some(dir) = pending.pop() {
            let Ok(entries) = fs.read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let Ok(metadata) = &entry.metadata else {
                    continue;
                };
                if metadata.is_dir() {
                    pending.push(entry.path);
                } else if metadata.is_file() && is_library(&entry.path) {
                    let bytes = read_file(&**fs, &entry.path).await?;
                    libraries.push((entry.path, OwnedBuffer::from(bytes)));
                }
            }
        }
    }
    Ok(libraries)
}

/// The guest's own `/` (with `/tmp`), like the runner's default but held to the run's budget.
fn root_fs(mounts: &[Mount], budget: DynFsMemoryLimiter) -> WasiFsRoot {
    let mapped: Vec<&str> = mounts.iter().map(|(path, _)| path.as_str()).collect();
    let tmp = RootFileSystemBuilder::default().build_tmp_ext(&mapped);
    tmp.set_memory_limiter(budget.clone());
    WasiFsRoot::from_filesystem(Arc::new(tmp)).with_memory_limiter_opt(Some(budget))
}

fn prepare(
    runner: &WasiRunner,
    package: &BinaryPackage,
    command: &str,
    runtime: Arc<RunRuntime>,
    root: WasiFsRoot,
) -> Result<WasiEnv> {
    let wasi = package
        .get_command(command)
        .with_context(|| format!("The package has no '{command}' command"))?
        .metadata()
        .annotation::<Wasi>("wasi")?
        .unwrap_or_else(|| Wasi::new(command));
    let exec_name = wasi
        .exec_name
        .clone()
        .unwrap_or_else(|| command.to_string());
    let runtime: Arc<dyn Runtime + Send + Sync> = runtime;
    let builder = runner
        .prepare_webc_env(
            &exec_name,
            &wasi,
            PackageOrHash::Package(package),
            RuntimeOrEngine::Runtime(runtime),
            Some(root),
        )
        .with_context(|| format!("Preparing '{command}' failed"))?;
    Ok(builder.build()?)
}
