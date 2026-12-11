//! The WASIX sandbox on Wasmer: pinned Wasmer registry packages (Python 3.13, bash, coreutils)
//! and the Python library layer, downloaded and sha256-checked on first use, loaded once per
//! process. An image can carry them ready, with the core compiled, in a directory
//! [`WasixHost::prepare`] fills (named by [`PREBUILT_DIR_ENV`]). Only executors and desktops
//! build this (feature `wasix`); API products never link it.

use std::fs::File;
use std::io::BufReader;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use async_trait::async_trait;
use flow_like_types::egress::is_public_ip;
use flow_like_wasix::virtual_fs::{FileSystem, mem_fs};
use flow_like_wasix::workspace::{CopyLimits, load_dir, read_file, store_dir, write_file};
use flow_like_wasix::{
    EXIT_TRAPPED, EgressPolicy, FsBudget, Layer, Mount, PinnedPackage, Sandbox, SandboxConfig,
    SandboxRun,
};
use serde::{Deserialize, Serialize};
use tokio::sync::OnceCell;

use super::artifact::{ArtifactSource, ArtifactStore, HttpArtifactSource, RuntimeArtifact};
pub use super::wasix_layer::{PYTHON_LAYER, PYTHON_LAYER_VERSION};
use super::wasix_worker::{WorkerCommand, WorkerPool};
use super::{
    NetworkPolicy, SandboxLimits, SandboxRequest, SandboxResponse, SandboxStatus, default_data_dir,
    files, resolve_interpreter, respond,
};
use crate::pyodide::network::{GuestNetwork, host_without_port};
use crate::pyodide::packages::{
    self, Mailbox, PackageFetcher, PackageTarget, ServeGuard, request_id,
};
use crate::pyodide::runtime::{BOOTSTRAP_SCRIPT, GuestOutcome, GuestRun};

/// A Wasmer registry package by the name its dependents use.
pub struct WasixPackage {
    pub name: &'static str,
    pub artifact: RuntimeArtifact,
}

pub const WASIX_PACKAGES: [WasixPackage; 3] = [
    WasixPackage {
        name: "python/python",
        artifact: RuntimeArtifact {
            id: "wasix-python",
            version: "3.13.20",
            file_name: "python.webc",
            sha256: "a9fa8202f1bf6a4eca8d31ee5f2b1970c8f45af5c5520cc954d28a133333d8e7",
            size: 61_744_083,
            urls: &[
                "https://cdn.flow-like.com/runtimes/wasix/python/3.13.20/python.webc",
                "https://cdn.wasmer.io/webcimages/a9fa8202f1bf6a4eca8d31ee5f2b1970c8f45af5c5520cc954d28a133333d8e7.webc",
            ],
        },
    },
    WasixPackage {
        name: "wasmer/bash",
        artifact: RuntimeArtifact {
            id: "wasix-bash",
            version: "1.0.25",
            file_name: "bash.webc",
            sha256: "059606d132e2e6bc1afe3b432ee64dcb1b1b059815c8bb213cf3b24798ef21e1",
            size: 1_870_786,
            urls: &[
                "https://cdn.flow-like.com/runtimes/wasix/bash/1.0.25/bash.webc",
                "https://cdn.wasmer.io/webcimages/059606d132e2e6bc1afe3b432ee64dcb1b1b059815c8bb213cf3b24798ef21e1.webc",
            ],
        },
    },
    WasixPackage {
        name: "wasmer/coreutils",
        artifact: RuntimeArtifact {
            id: "wasix-coreutils",
            version: "1.0.27",
            file_name: "coreutils.webc",
            sha256: "35028c4e6b9fa8cccdffdcab2007d1df3af31b3f2b22fb890d022d7ae723bbd3",
            size: 12_703_522,
            urls: &[
                "https://cdn.flow-like.com/runtimes/wasix/coreutils/1.0.27/coreutils.webc",
                "https://cdn.wasmer.io/webcimages/35028c4e6b9fa8cccdffdcab2007d1df3af31b3f2b22fb890d022d7ae723bbd3.webc",
            ],
        },
    },
];

/// Every linear memory of a sandboxed process is capped at this.
const MEMORY_BYTES: usize = 1024 * 1024 * 1024;

/// Where the library layer appears in a run; [`python_env`] puts it on `PYTHONPATH`.
pub const PYTHON_LAYER_PATH: &str = "/opt/python/site-packages";
/// A read-only directory [`WasixHost::prepare`] filled, e.g. in an image; checked before the
/// host's own data directory.
pub const PREBUILT_DIR_ENV: &str = "FLOW_LIKE_WASIX_PREBUILT_DIR";
const ARTIFACTS_DIR: &str = "artifacts";
const MODULES_DIR: &str = "wasix-modules";
const LAYERS_DIR: &str = "wasix-python-layer";
const LAYER_COMPLETE: &str = ".complete";
/// What [`WasixHost::prepare`] runs: Python, bash, coreutils and the core libraries, whose
/// compiled modules an image carries. The other libraries compile when a run first imports them.
const PREPARED_RUN: &str = "\
import subprocess
import numpy, pandas, PIL.Image
import matplotlib
matplotlib.use('Agg')
import matplotlib.pyplot
outputs['bash'] = subprocess.run(
    ['bash', '-c', 'echo ok | tr a-z A-Z'], capture_output=True, text=True
).stdout.strip()
";
/// Compiling the core cold happens inside that run.
const PREPARED_RUN_WALL_TIME: Duration = Duration::from_secs(900);
const GUEST_FLOW: &str = "/flow";
/// Files a `code_run` program may leave in its directories, beyond which the rest is dropped.
const MAX_GUEST_FILES: usize = 10_000;
/// Room in memory for what a program writes to `/tmp` and its own directories, on top of the
/// copy of `/flow`.
const SCRATCH_BYTES: u64 = 256 * 1024 * 1024;
/// Where micropip installs inside the guest: in its memory, outside the `/flow` copied back.
const GUEST_SITE: &str = "/tmp/flow-site";

/// The environment a run needs to import the library layer.
pub fn python_env() -> Vec<(String, String)> {
    vec![
        ("PYTHONPATH".to_string(), PYTHON_LAYER_PATH.to_string()),
        ("MPLCONFIGDIR".to_string(), "/tmp/matplotlib".to_string()),
    ]
}

pub struct WasixHost {
    data_dir: PathBuf,
    store: ArtifactStore,
    prebuilt: Option<Prebuilt>,
    sandbox: OnceCell<Arc<Sandbox>>,
    python_layer: OnceCell<Arc<Layer>>,
    fetcher: Arc<PackageFetcher>,
    workers: Option<WorkerPool>,
}

/// What [`WasixHost::prepare`] left in a data directory.
#[derive(Debug, Clone, Copy)]
pub struct Prepared {
    pub modules: usize,
    pub module_bytes: u64,
}

/// What an image carries ready: the same layout as a host's data directory, never written.
struct Prebuilt {
    dir: PathBuf,
    store: ArtifactStore,
}

impl WasixHost {
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        Self::with_source(data_dir, Arc::new(HttpArtifactSource::default()))
    }

    pub fn with_source(data_dir: impl Into<PathBuf>, source: Arc<dyn ArtifactSource>) -> Self {
        let data_dir = data_dir.into();
        Self {
            store: ArtifactStore::new(data_dir.join(ARTIFACTS_DIR), source),
            fetcher: Arc::new(PackageFetcher::new(Some(data_dir.join("pypi")))),
            data_dir,
            prebuilt: None,
            sandbox: OnceCell::new(),
            python_layer: OnceCell::new(),
            workers: None,
        }
    }

    /// Runs every program in worker processes started with `command`, each its own host over
    /// this data directory (see [`super::wasix_worker`]).
    pub fn with_workers(mut self, command: WorkerCommand) -> Self {
        self.workers = Some(WorkerPool::new(command));
        self
    }

    /// Uses what `dir` carries ready (see [`WasixHost::prepare`]) before downloading or compiling.
    /// Modules it lacks compile into memory only: the hosts that carry one (executor images) run
    /// one process per environment, and their `/tmp` is small or memory-backed. For the same
    /// reason micropip's downloads are not kept on disk there.
    pub fn with_prebuilt(mut self, dir: impl Into<PathBuf>) -> Self {
        let dir = dir.into();
        self.fetcher = Arc::new(PackageFetcher::new(None));
        self.prebuilt = Some(Prebuilt {
            store: ArtifactStore::new(
                dir.join(ARTIFACTS_DIR),
                Arc::new(HttpArtifactSource::default()),
            ),
            dir,
        });
        self
    }

    /// Bytes still to download before the first run; 0 once every package is present.
    pub fn download_bytes(&self) -> u64 {
        WASIX_PACKAGES
            .iter()
            .filter(|package| self.ready_package(&package.artifact).is_none())
            .filter(|package| !self.store.is_installed(&package.artifact))
            .map(|package| package.artifact.size)
            .sum()
    }

    /// Bytes still to download before the library layer can load.
    pub fn python_layer_download_bytes(&self) -> u64 {
        if self.installed_layer_dir().is_some() {
            return 0;
        }
        PYTHON_LAYER
            .iter()
            .filter(|wheel| !self.store.is_installed(wheel))
            .map(|wheel| wheel.size)
            .sum()
    }

    /// The sandbox, downloading and loading the packages on first use.
    pub async fn sandbox(&self) -> Result<Arc<Sandbox>> {
        self.sandbox
            .get_or_try_init(|| async {
                let mut pinned = Vec::with_capacity(WASIX_PACKAGES.len());
                for package in &WASIX_PACKAGES {
                    let path = match self.ready_package(&package.artifact) {
                        Some(path) => path,
                        None => self.store.ensure(&package.artifact).await?,
                    };
                    pinned.push(PinnedPackage {
                        name: package.name.to_string(),
                        version: package.artifact.version.to_string(),
                        path,
                    });
                }
                let config = SandboxConfig {
                    memory_bytes: MEMORY_BYTES,
                    cache_dir: self
                        .prebuilt
                        .is_none()
                        .then(|| self.data_dir.join(MODULES_DIR)),
                    prebuilt_cache_dir: self
                        .prebuilt
                        .as_ref()
                        .map(|prebuilt| prebuilt.dir.join(MODULES_DIR)),
                };
                Ok(Arc::new(Sandbox::load(&pinned, config).await?))
            })
            .await
            .cloned()
    }

    /// Python's library layer (numpy, pandas, scipy, …), unpacked once per version and mapped
    /// read-only into every run that mounts it at [`PYTHON_LAYER_PATH`].
    pub async fn python_layer(&self) -> Result<Arc<Layer>> {
        self.python_layer
            .get_or_try_init(|| async {
                let dir = match self.installed_layer_dir() {
                    Some(dir) => dir,
                    None => {
                        let dir = layer_dir(&self.data_dir);
                        self.install_layer(&dir).await?;
                        dir
                    }
                };
                let layer = tokio::task::spawn_blocking(move || Layer::open(&dir)).await??;
                Ok(Arc::new(layer))
            })
            .await
            .cloned()
    }

    fn ready_package(&self, artifact: &RuntimeArtifact) -> Option<PathBuf> {
        let prebuilt = self.prebuilt.as_ref()?;
        prebuilt
            .store
            .is_installed(artifact)
            .then(|| prebuilt.store.path_of(artifact))
    }

    fn installed_layer_dir(&self) -> Option<PathBuf> {
        self.prebuilt
            .iter()
            .map(|prebuilt| layer_dir(&prebuilt.dir))
            .chain([layer_dir(&self.data_dir)])
            .find(|dir| dir.join(LAYER_COMPLETE).exists())
    }

    async fn install_layer(&self, dir: &Path) -> Result<()> {
        let mut wheels = Vec::with_capacity(PYTHON_LAYER.len());
        for wheel in &PYTHON_LAYER {
            wheels.push(self.store.ensure(wheel).await?);
        }
        let target = dir.to_path_buf();
        let unpacked = wheels.clone();
        tokio::task::spawn_blocking(move || install_unpacked(&unpacked, &target)).await??;
        for wheel in wheels {
            let _ = tokio::fs::remove_file(wheel).await;
        }
        Ok(())
    }

    /// Fills the data directory with what a host otherwise downloads and compiles on first use:
    /// the packages, the unpacked library layer and the compiled modules of [`PREPARED_RUN`],
    /// which also checks that Python with its libraries and bash work. Another host reads the
    /// directory with [`WasixHost::with_prebuilt`]; run this on the machine type that will (e.g.
    /// while building its image), since a host that cannot use a compiled module compiles anew.
    pub async fn prepare(&self) -> Result<Prepared> {
        let mut run = SandboxRequest::new(super::Language::Python, PREPARED_RUN);
        run.packages = vec!["pandas".to_string(), "matplotlib".to_string()];
        run.limits.wall_time = PREPARED_RUN_WALL_TIME;
        let response = self.run_python(run).await;
        anyhow::ensure!(
            response.status == SandboxStatus::Ok && response.outputs["bash"] == "OK",
            "The prepared sandbox does not run Python with its libraries and bash: {:?} {}\n{}",
            response.status,
            response.error.unwrap_or_default(),
            response.stderr
        );
        modules_in(&self.data_dir.join(MODULES_DIR))
    }

    /// Runs `request` with `python /flow/bootstrap.py` over an in-memory copy of the staged
    /// directory, with the library layer importable and the toolbox's programs startable.
    pub async fn run_python(&self, request: SandboxRequest) -> SandboxResponse {
        let started = Instant::now();
        let mut response = self
            .execute_python(request)
            .await
            .unwrap_or_else(|(status, message)| SandboxResponse::failed(status, message, started));
        response.duration_ms = started.elapsed().as_millis() as u64;
        response
    }

    async fn execute_python(
        &self,
        request: SandboxRequest,
    ) -> std::result::Result<SandboxResponse, (SandboxStatus, String)> {
        let error = |error: anyhow::Error| (SandboxStatus::Error, format!("{error:#}"));
        resolve_interpreter(&request).map_err(|message| (SandboxStatus::Error, message))?;
        let limits = &request.limits;
        let staged =
            files::validate_inputs(&request.files, limits.max_input_bytes).map_err(error)?;

        let exec_dir = tempfile::Builder::new()
            .prefix("flow-wasix-")
            .tempdir()
            .context("create sandbox directory")
            .map_err(error)?;
        let root = exec_dir.path();
        let hosts = allowed_hosts(&request.network);
        let network = if hosts.is_some() {
            GuestNetwork::PublicInternet
        } else {
            GuestNetwork::Off
        };
        let scripts = files::Scripts {
            bootstrap_name: "bootstrap.py",
            bootstrap: BOOTSTRAP_SCRIPT,
            code_name: "code.py",
        };
        let micropip = files::Micropip {
            install: super::packages_to_install(&request.packages),
            config: packages::guest_config(PackageTarget::Wasix, GUEST_FLOW, GUEST_SITE),
        };
        files::stage(root, &request, &network, &scripts, Some(&micropip))
            .await
            .map_err(error)?;
        let copy = copy_limits(limits);
        let output = self
            .run_dir(
                DirRun {
                    command: "python".to_string(),
                    args: vec![format!("{GUEST_FLOW}/{}", scripts.bootstrap_name)],
                    env: vec![("HOME".to_string(), "/tmp".to_string())],
                    cwd: Some(format!("{GUEST_FLOW}/out")),
                    stdin: String::new(),
                    dir: root.to_path_buf(),
                    guest_dir: GUEST_FLOW.to_string(),
                    max_files: copy.max_files,
                    max_file_bytes: copy.max_file_bytes,
                    max_total_bytes: copy.max_total_bytes,
                    file_budget: file_budget(copy),
                    layer: LayerUse::Required,
                    hosts,
                    wall_time_ms: duration_ms(limits.wall_time),
                    output_bytes: limits.max_output_bytes,
                    micropip: true,
                },
                &|| false,
            )
            .await
            .map_err(|failure| match failure {
                DirFailure::Unavailable(message) => (
                    SandboxStatus::Unavailable,
                    format!("python runtime is not ready: {message}"),
                ),
                DirFailure::NotStarted(message) => (SandboxStatus::Error, message),
            })?;
        let store_error = output.store_error.clone();
        let mut response = respond(root, &staged, &request, guest_run(output)).await;
        if let Some(error) = store_error {
            response.truncated.files = true;
            response.stderr.push_str(&format!(
                "\n[sandbox] Some files were not returned: {error}"
            ));
        }
        Ok(response)
    }

    /// Runs `run` over a copy of its host directory: in a worker process when this host has
    /// workers (see [`super::wasix_worker`]), else here.
    pub async fn run_dir(
        &self,
        run: DirRun,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> std::result::Result<DirOutput, DirFailure> {
        match &self.workers {
            Some(workers) => workers.run(run, cancelled).await,
            None => self.run_dir_here(run, cancelled, &|_| {}).await,
        }
    }

    /// [`Self::run_dir`] in this process; `progress` hears when the program starts and ends.
    pub(super) async fn run_dir_here(
        &self,
        run: DirRun,
        cancelled: &(dyn Fn() -> bool + Sync),
        progress: &(dyn Fn(RunPhase) + Sync),
    ) -> std::result::Result<DirOutput, DirFailure> {
        let sandbox = self
            .sandbox()
            .await
            .map_err(|error| DirFailure::Unavailable(format!("{error:#}")))?;
        let copy = CopyLimits {
            max_files: run.max_files,
            max_file_bytes: run.max_file_bytes,
            max_total_bytes: run.max_total_bytes,
        };
        let budget = FsBudget::shared(run.file_budget);
        let dir = load_dir(&run.dir, copy, &budget).await.map_err(|error| {
            DirFailure::NotStarted(format!(
                "The working directory could not be copied into the sandbox: {error:#}"
            ))
        })?;

        let mut env = run.env;
        let mut mounts: Vec<Mount> = vec![(run.guest_dir.clone(), dir.clone())];
        let mut layer_error = None;
        match self
            .python_layer()
            .await
            .and_then(|layer| layer.filesystem(&budget))
        {
            Ok(site) => {
                env.extend(python_env());
                mounts.push((PYTHON_LAYER_PATH.to_string(), site));
            }
            Err(error) if run.layer == LayerUse::Required => {
                return Err(DirFailure::Unavailable(format!("{error:#}")));
            }
            Err(error) => layer_error = Some(format!("{error:#}")),
        }
        let package_server = run
            .micropip
            .then(|| ServeGuard::spawn(Arc::new(MemMailbox(dir.clone())), self.fetcher.clone()));

        progress(RunPhase::Started);
        let output = sandbox
            .run(
                SandboxRun {
                    command: run.command,
                    args: run.args,
                    env,
                    cwd: run.cwd,
                    stdin: run.stdin.into_bytes(),
                    mounts,
                    egress: run.hosts.map(egress_policy),
                    wall_time: Duration::from_millis(run.wall_time_ms),
                    output_bytes: run.output_bytes,
                    fs_budget: budget,
                },
                cancelled,
            )
            .await;
        drop(package_server);
        progress(RunPhase::Ran);
        if let Some(message) = output.start_error {
            return Err(DirFailure::NotStarted(message));
        }
        let store_error = store_dir(&*dir, &run.dir, copy)
            .await
            .err()
            .map(|error| format!("{error:#}"));
        Ok(DirOutput {
            exit_code: output.exit_code,
            timed_out: output.timed_out,
            cancelled: output.cancelled,
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            stdout_omitted: output.stdout_omitted,
            stderr_omitted: output.stderr_omitted,
            error: output.error,
            duration_ms: duration_ms(output.duration),
            layer_error,
            store_error,
        })
    }
}

/// One run over a host directory: copied into the guest's memory at `guest_dir`, run, and what
/// the program leaves there copied back. Crosses into a worker process as JSON.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirRun {
    pub command: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    /// The working directory inside the sandbox.
    pub cwd: Option<String>,
    pub stdin: String,
    pub dir: PathBuf,
    pub guest_dir: String,
    pub max_files: usize,
    pub max_file_bytes: u64,
    pub max_total_bytes: u64,
    /// Memory for the copy, what the program writes and `/tmp`.
    pub file_budget: usize,
    pub layer: LayerUse,
    /// Hosts the program may reach, at public addresses only; `None`: no network.
    pub hosts: Option<Vec<String>>,
    pub wall_time_ms: u64,
    /// Per stream; the start and the end are kept.
    pub output_bytes: usize,
    /// Answers micropip's downloads through `<guest_dir>/.pip`.
    pub micropip: bool,
}

/// Whether a run needs Python's library layer mounted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LayerUse {
    /// The run fails as unavailable without it.
    Required,
    /// The run goes ahead without it and says why in [`DirOutput::layer_error`].
    Optional,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct DirOutput {
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub cancelled: bool,
    pub stdout: String,
    pub stderr: String,
    pub stdout_omitted: u64,
    pub stderr_omitted: u64,
    /// The process ended without an exit code, e.g. a trap.
    pub error: Option<String>,
    pub duration_ms: u64,
    pub layer_error: Option<String>,
    /// Why changed files did not all come back.
    pub store_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum DirFailure {
    /// The sandbox or a library it needs could not be readied.
    Unavailable(String),
    /// The program never started.
    NotStarted(String),
}

impl std::fmt::Display for DirFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unavailable(message) | Self::NotStarted(message) => f.write_str(message),
        }
    }
}

/// When the program of a run starts and when it has ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RunPhase {
    Started,
    Ran,
}

fn duration_ms(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// micropip's mailbox in a run's in-memory `/flow`, mounted at [`GUEST_FLOW`].
struct MemMailbox(Arc<mem_fs::FileSystem>);

impl MemMailbox {
    fn path(dir: &str, name: &str) -> PathBuf {
        PathBuf::from(format!("/.pip/{dir}/{name}"))
    }
}

#[async_trait]
impl Mailbox for MemMailbox {
    async fn pending(&self) -> Result<Vec<String>> {
        let mut ids = Vec::new();
        for entry in self.0.read_dir(Path::new("/.pip/req"))? {
            if let Some(id) = entry?
                .path
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(request_id)
            {
                ids.push(id.to_string());
            }
        }
        Ok(ids)
    }

    async fn take(&self, id: &str) -> Result<Vec<u8>> {
        let path = Self::path("req", &format!("{id}.json"));
        let bytes = read_file(&*self.0, &path).await?;
        self.0.remove_file(&path)?;
        Ok(bytes)
    }

    async fn answer(&self, id: &str, status: &[u8], body: &[u8]) -> Result<()> {
        if !body.is_empty() {
            write_file(&*self.0, &Self::path("res", &format!("{id}.body")), body).await?;
        }
        let part = Self::path("res", &format!("{id}.part"));
        write_file(&*self.0, &part, status).await?;
        self.0
            .rename(&part, &Self::path("res", &format!("{id}.json")))
            .await?;
        Ok(())
    }
}

fn modules_in(dir: &Path) -> Result<Prepared> {
    let mut prepared = Prepared {
        modules: 0,
        module_bytes: 0,
    };
    let mut pending = vec![dir.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let entries = std::fs::read_dir(&dir)
            .with_context(|| format!("Listing compiled modules in '{}' failed", dir.display()))?;
        for entry in entries {
            let entry = entry?;
            let metadata = entry.metadata()?;
            if metadata.is_dir() {
                pending.push(entry.path());
            } else {
                prepared.modules += 1;
                prepared.module_bytes += metadata.len();
            }
        }
    }
    Ok(prepared)
}

fn layer_dir(root: &Path) -> PathBuf {
    root.join(LAYERS_DIR).join(PYTHON_LAYER_VERSION)
}

fn guest_run(output: DirOutput) -> GuestRun {
    let outcome = match (output.timed_out, output.error, output.exit_code) {
        (true, _, _) => GuestOutcome::TimedOut,
        (_, Some(error), _) => GuestOutcome::Failed(error),
        (_, None, Some(EXIT_TRAPPED)) => {
            GuestOutcome::Failed("The Python process crashed (a WebAssembly trap)".to_string())
        }
        _ => GuestOutcome::Exited,
    };
    GuestRun {
        outcome,
        stdout: output.stdout,
        stderr: output.stderr,
    }
}

/// The names the call listed, lowercased and without ports; `None`: no network.
fn allowed_hosts(policy: &NetworkPolicy) -> Option<Vec<String>> {
    let NetworkPolicy::AllowHosts(hosts) = policy else {
        return None;
    };
    let hosts: Vec<String> = hosts
        .iter()
        .map(|host| {
            host_without_port(host)
                .trim_end_matches('.')
                .to_ascii_lowercase()
        })
        .filter(|host| !host.is_empty())
        .collect();
    (!hosts.is_empty()).then_some(hosts)
}

/// Only `hosts`, and only public addresses they resolve to.
fn egress_policy(hosts: Vec<String>) -> EgressPolicy {
    EgressPolicy {
        hosts,
        allow_ip: Arc::new(is_public_ip),
    }
}

fn file_budget(copy: CopyLimits) -> usize {
    usize::try_from(copy.max_total_bytes + SCRATCH_BYTES).unwrap_or(usize::MAX)
}

fn copy_limits(limits: &SandboxLimits) -> CopyLimits {
    let largest = limits.max_input_bytes.max(limits.max_result_bytes);
    CopyLimits {
        max_files: MAX_GUEST_FILES,
        max_file_bytes: largest,
        max_total_bytes: limits.max_input_bytes + limits.max_result_bytes + largest,
    }
}

/// Unpacks `wheels` next to `dir` and moves the result into place in one rename, so `dir`
/// exists only complete. Another process that got there first wins.
fn install_unpacked(wheels: &[PathBuf], dir: &Path) -> Result<()> {
    let staging = dir.with_extension(format!("partial-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&staging);
    for wheel in wheels {
        unpack_wheel(wheel, &staging)?;
    }
    std::fs::write(staging.join(LAYER_COMPLETE), PYTHON_LAYER_VERSION)?;
    if let Err(error) = std::fs::rename(&staging, dir) {
        let _ = std::fs::remove_dir_all(&staging);
        if !dir.join(LAYER_COMPLETE).exists() {
            return Err(error)
                .with_context(|| format!("Installing the layer at '{}' failed", dir.display()));
        }
    }
    prune_old_layers(dir);
    Ok(())
}

fn prune_old_layers(current: &Path) {
    let (Some(parent), Some(name)) = (current.parent(), current.file_name()) else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten() {
        let other = entry.file_name();
        if other != name && !other.to_string_lossy().contains(".partial-") {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// Unpacks a wheel the way an installer lays out site-packages; links are left out.
fn unpack_wheel(wheel: &Path, site: &Path) -> Result<()> {
    let file =
        File::open(wheel).with_context(|| format!("Opening '{}' failed", wheel.display()))?;
    let mut archive = zip::ZipArchive::new(BufReader::new(file))
        .with_context(|| format!("'{}' is not a wheel", wheel.display()))?;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        if entry.is_dir() || entry.is_symlink() {
            continue;
        }
        let Some(relative) = entry.enclosed_name().and_then(|name| site_path(&name)) else {
            continue;
        };
        let target = site.join(relative);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut out = File::create(&target)
            .with_context(|| format!("Writing '{}' failed", target.display()))?;
        std::io::copy(&mut entry, &mut out)?;
    }
    Ok(())
}

/// Where a wheel entry belongs in site-packages: `<name>.data/purelib` and `platlib` move to
/// the root; the rest of `.data` (scripts, headers, man pages) and the packages' own test
/// suites (`tests/`, 79 MB of the layer) are not needed.
fn site_path(entry: &Path) -> Option<PathBuf> {
    if entry.components().any(|part| part.as_os_str() == "tests") {
        return None;
    }
    let mut parts = entry.components();
    let Component::Normal(first) = parts.next()? else {
        return None;
    };
    if !first.to_string_lossy().ends_with(".data") {
        return Some(entry.to_path_buf());
    }
    let Component::Normal(scheme) = parts.next()? else {
        return None;
    };
    let rest: PathBuf = parts.collect();
    (matches!(scheme.to_str(), Some("purelib" | "platlib")) && !rest.as_os_str().is_empty())
        .then_some(rest)
}

/// The process's host: in worker processes once [`super::wasix_worker::enable`] was called.
pub fn shared_wasix() -> Arc<WasixHost> {
    static SHARED: OnceLock<Arc<WasixHost>> = OnceLock::new();
    SHARED
        .get_or_init(|| {
            let data_dir = default_data_dir();
            let host = local_host(&data_dir);
            Arc::new(match super::wasix_worker::enabled_command(&data_dir) {
                Some(command) => host.with_workers(command),
                None => host,
            })
        })
        .clone()
}

/// A host running programs in this process, with what [`PREBUILT_DIR_ENV`] names.
pub(super) fn local_host(data_dir: &Path) -> WasixHost {
    let host = WasixHost::new(data_dir);
    match std::env::var_os(PREBUILT_DIR_ENV) {
        Some(dir) => host.with_prebuilt(dir),
        None => host,
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;
    use crate::sandbox::artifact::sha256_hex;

    #[test]
    fn wheel_entries_land_where_an_installer_puts_them() {
        let site = |entry: &str| site_path(Path::new(entry)).map(|p| p.display().to_string());
        assert_eq!(
            site("numpy/__init__.py").as_deref(),
            Some("numpy/__init__.py")
        );
        assert_eq!(
            site("numpy-2.5.1.dist-info/METADATA").as_deref(),
            Some("numpy-2.5.1.dist-info/METADATA")
        );
        assert_eq!(
            site("pkg-1.0.data/purelib/pkg/a.py").as_deref(),
            Some("pkg/a.py")
        );
        assert_eq!(
            site("pkg-1.0.data/platlib/pkg/b.so").as_deref(),
            Some("pkg/b.so")
        );
        assert_eq!(site("sympy-1.14.0.data/data/share/man/man1/isympy.1"), None);
        assert_eq!(site("pkg-1.0.data/scripts/run"), None);
        assert_eq!(site("pkg-1.0.data/purelib"), None);
        assert_eq!(site("scipy/stats/tests/test_stats.py"), None);
        assert_eq!(site("pkg-1.0.data/platlib/pkg/tests/data.csv"), None);
        assert_eq!(
            site("numpy/testing/__init__.py").as_deref(),
            Some("numpy/testing/__init__.py")
        );
    }

    #[test]
    fn a_wheel_unpacks_without_links_or_escaping_paths() {
        let dir = tempfile::tempdir().unwrap();
        let wheel = dir.path().join("pkg.whl");
        let mut zip = zip::ZipWriter::new(File::create(&wheel).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("pkg/__init__.py", options).unwrap();
        zip.write_all(b"x = 1\n").unwrap();
        zip.start_file("../escape.py", options).unwrap();
        zip.write_all(b"bad").unwrap();
        zip.add_symlink("pkg/link", "/etc/passwd", options).unwrap();
        zip.start_file("pkg-1.0.data/purelib/extra.py", options)
            .unwrap();
        zip.write_all(b"y = 2\n").unwrap();
        zip.finish().unwrap();

        let site = dir.path().join("site");
        unpack_wheel(&wheel, &site).unwrap();
        assert_eq!(
            std::fs::read_to_string(site.join("pkg/__init__.py")).unwrap(),
            "x = 1\n"
        );
        assert_eq!(
            std::fs::read_to_string(site.join("extra.py")).unwrap(),
            "y = 2\n"
        );
        assert!(!dir.path().join("escape.py").exists());
        assert!(std::fs::symlink_metadata(site.join("pkg/link")).is_err());
    }

    #[test]
    fn a_finished_layer_replaces_nothing_and_old_versions_go() {
        let dir = tempfile::tempdir().unwrap();
        let wheel = dir.path().join("pkg.whl");
        let mut zip = zip::ZipWriter::new(File::create(&wheel).unwrap());
        zip.start_file("pkg/__init__.py", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"x = 1\n").unwrap();
        zip.finish().unwrap();

        let layers = dir.path().join("layers");
        std::fs::create_dir_all(layers.join("old-version")).unwrap();
        let current = layers.join(PYTHON_LAYER_VERSION);
        install_unpacked(std::slice::from_ref(&wheel), &current).unwrap();
        assert!(current.join(LAYER_COMPLETE).exists());
        assert!(!layers.join("old-version").exists());

        std::fs::write(current.join("pkg/__init__.py"), "kept").unwrap();
        install_unpacked(&[wheel], &current).unwrap();
        assert_eq!(
            std::fs::read_to_string(current.join("pkg/__init__.py")).unwrap(),
            "kept"
        );
        assert_eq!(std::fs::read_dir(&layers).unwrap().count(), 1);
    }

    #[test]
    fn network_names_lose_ports_and_case_and_nothing_listed_means_none() {
        assert!(allowed_hosts(&NetworkPolicy::Off).is_none());
        assert!(allowed_hosts(&NetworkPolicy::AllowHosts(Vec::new())).is_none());
        let policy = egress_policy(
            allowed_hosts(&NetworkPolicy::AllowHosts(vec![
                "API.Example.com:8443".to_string(),
                "example.org.".to_string(),
                "[2001:db8::1]".to_string(),
            ]))
            .unwrap(),
        );
        assert_eq!(
            policy.hosts,
            ["api.example.com", "example.org", "2001:db8::1"]
        );
        assert!(!(policy.allow_ip)("10.0.0.1".parse().unwrap()));
        assert!((policy.allow_ip)("1.1.1.1".parse().unwrap()));
    }

    #[test]
    fn the_pins_are_well_formed_and_cover_every_scientific_package() {
        for wheel in &PYTHON_LAYER {
            assert_eq!(wheel.sha256.len(), 64, "{}", wheel.id);
            assert!(wheel.size > 0 && wheel.urls.len() == 2, "{}", wheel.id);
            assert!(wheel.file_name.ends_with(".whl"), "{}", wheel.id);
        }
        let ids: String = PYTHON_LAYER.iter().map(|w| w.sha256).collect();
        assert!(sha256_hex(ids.as_bytes()).starts_with(PYTHON_LAYER_VERSION));
        for package in super::super::SCIENTIFIC_PACKAGES {
            assert!(
                PYTHON_LAYER
                    .iter()
                    .any(|wheel| wheel.id == format!("wasix-wheel-{package}")),
                "{package} is not in the layer"
            );
        }
    }
}
