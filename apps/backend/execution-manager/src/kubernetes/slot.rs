//! Supervises the runs of one execution slot inside its gVisor sandbox.
//!
//! A single-run slot starts the executor directly and serves one assignment.
//! A shared slot serves up to `SLOT_RUNS` runs of one app at once, each
//! launched into its own namespaces (see [`super::launch`]). Either way only
//! this supervisor holds a run's gateway identity: the run reaches egress
//! through its own socket, which is forwarded with that run's proxy token.
//!
//! Each run's private memory is sampled. A shared slot stops a run above its
//! budget, and stops the largest run when the sandbox runs low, so one run
//! cannot take its neighbours down. "Low" is measured on gVisor's anonymous
//! memory, which includes tmpfs and excludes the executor binary's file pages:
//! those live once in the node's page cache. The external manager and gateway
//! still enforce cancellation, lifetime and egress if this adapter is compromised.
use super::{launch, packages::PackageCache, read_line};
use crate::{
    Dispatch, EVENT_STALL_TIMEOUT, Error, MAX_EVENT, MAX_INPUT, MAX_OUTPUT, Mode, Result,
    config::{positive, safe_id},
    gateway::proxy::{PREAMBLE, valid_proxy_token},
};
use axum::{
    Router,
    body::{Body, Bytes, to_bytes},
    extract::{Request, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use flow_like_types_contracts::dispatch::PACKAGE_CACHE_ENV;
use hyper_util::{
    rt::{TokioIo, TokioTimer},
    service::TowerToHyperService,
};
use serde::{Deserialize, de::IgnoredAny};
use serde_json::json;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    convert::Infallible,
    env,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU32, AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream, UnixListener},
    process::{Child, Command},
    sync::{Notify, Semaphore, mpsc},
    time::Instant,
};
use tokio_stream::wrappers::ReceiverStream;
use tokio_util::sync::CancellationToken;

const RUN_SOCKETS: &str = "/tmp/flow-like-runs";
const SOCKET: &str = "proxy.sock";
const LOOPBACK_PROXY: &str = "http://127.0.0.1:3128";
const MIB: u64 = 1024 * 1024;
const SAMPLE_INTERVAL: Duration = Duration::from_millis(500);
const REPORT_STEP: u64 = 8 * MIB;
const REPORT_INTERVAL: Duration = Duration::from_secs(10);
const PRESSURE_COOLDOWN: Duration = Duration::from_secs(3);
const PREPARE_TIMEOUT: Duration = Duration::from_secs(180);
const GATEWAY_START: Duration = Duration::from_secs(120);
const LANE_WAIT: Duration = Duration::from_secs(60);
const LANE_FAILURES: usize = 3;
const REMEMBERED_CANCELLATIONS: usize = 1024;
/// Prepared executors kept beyond the runs waiting for one; preparing one takes about 0.6 s.
const SPARE_LANES: usize = 2;
/// Pod memory that gVisor's `AnonPages` does not show: the sandbox kernel and
/// the executor binary's pages in the host page cache (lab, runsc 2026-11).
const UNCOUNTED_MEMORY: u64 = 192 * MIB;
const EXECUTOR_WORKERS: usize = 2;
/// The longest a run waits for its packages to reach the slot's cache; after
/// that its executor downloads what is missing itself.
const PACKAGE_PREFETCH_LIMIT: Duration = Duration::from_secs(600);

type Chunk = std::result::Result<Bytes, Infallible>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    mode: Mode,
    payload: Dispatch,
    proxy_token: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Cancellation {
    run_id: String,
}

struct Assignment {
    mode: Mode,
    payload: Dispatch,
}

struct Settings {
    token: String,
    runs: usize,
    run_memory: u64,
    tmp_mb: u64,
    memory_limit: u64,
    idle: Duration,
    maximum_duration: u64,
    gateway: (String, u16),
    workers: usize,
    /// Disk budget of the package cache; `None` without one.
    package_cache: Option<u64>,
}

impl Settings {
    fn from_env() -> Result<Self> {
        let token = env::var("SLOT_TOKEN").map_err(|_| Error::invalid("SLOT_TOKEN is required"))?;
        if token.len() < 32 {
            return Err(Error::invalid(
                "SLOT_TOKEN must contain at least 32 characters",
            ));
        }
        let runs = positive("SLOT_RUNS", 1, 32)? as usize;
        let shared = runs > 1;
        Ok(Self {
            token,
            runs,
            run_memory: if shared {
                positive("SLOT_RUN_MEMORY_MB", 512, 262_144)? * MIB
            } else {
                0
            },
            tmp_mb: positive("SLOT_TMP_MB", 256, 65_536)?,
            memory_limit: positive("SLOT_MEMORY_LIMIT_MB", 1024, 1_048_576)? * MIB,
            idle: Duration::from_secs(positive("SLOT_MAX_AGE_SECONDS", 600, 3600)?),
            maximum_duration: positive("EXECUTION_TIMEOUT_SECONDS", 3600, 86400)? + 300,
            gateway: endpoint("SLOT_GATEWAY_ENDPOINT")?,
            workers: std::thread::available_parallelism()
                .map_or(1, usize::from)
                .min(EXECUTOR_WORKERS),
            package_cache: (shared
                && env::var_os("SLOT_PACKAGE_CACHE_MB").is_some()
                && Path::new(launch::PACKAGE_CACHE).is_dir())
            .then(|| positive("SLOT_PACKAGE_CACHE_MB", 2048, 1_048_576))
            .transpose()?
            .map(|mb| mb * MIB),
        })
    }

    fn shared(&self) -> bool {
        self.runs > 1
    }

    /// Memory the runs, their tmpfs and the prepared executors may hold together.
    fn run_capacity(&self) -> u64 {
        self.memory_limit.saturating_sub(UNCOUNTED_MEMORY)
    }

    fn pressure_reserve(&self) -> u64 {
        (64 * MIB).max(self.memory_limit / 20)
    }

    /// Sizes the executor's own caches: one run's budget, or the whole Pod.
    fn executor_memory_mb(&self) -> u64 {
        if self.shared() {
            self.run_memory / MIB
        } else {
            self.memory_limit / MIB
        }
    }
}

fn endpoint(name: &str) -> Result<(String, u16)> {
    serde_json::from_str(
        &env::var(name).map_err(|_| Error::invalid(format!("{name} is required")))?,
    )
    .map_err(|_| Error::invalid(format!("Invalid {name}")))
}

/// Why the supervisor ended a run. Reported to the manager before the exit code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stop {
    Cancelled,
    Timeout,
    MemoryBudget {
        used: u64,
        limit: u64,
    },
    MemoryPressure {
        used: u64,
        available: u64,
        neighbours: usize,
    },
}

impl Stop {
    fn record(self) -> serde_json::Value {
        let stop = match self {
            Self::Cancelled => json!({"reason":"cancelled"}),
            Self::Timeout => json!({"reason":"timeout"}),
            Self::MemoryBudget { used, limit } => {
                json!({"reason":"memory_budget","memory_bytes":used,"limit_bytes":limit})
            }
            Self::MemoryPressure {
                used,
                available,
                neighbours,
            } => json!({"reason":"memory_pressure","memory_bytes":used,
                "available_bytes":available,"neighbours":neighbours}),
        };
        json!({ "slot_stop": stop })
    }

    fn name(self) -> &'static str {
        match self {
            Self::Cancelled => "cancelled",
            Self::Timeout => "timeout",
            Self::MemoryBudget { .. } => "memory_budget",
            Self::MemoryPressure { .. } => "memory_pressure",
        }
    }
}

struct Run {
    id: String,
    pid: AtomicU32,
    stop: CancellationToken,
    reason: OnceLock<Stop>,
    memory: AtomicU64,
    peak: AtomicU64,
    /// CPU time of the run's process tree, its executor's preparation included.
    cpu_millis: AtomicU64,
}

impl Run {
    fn new(id: &str) -> Self {
        Self {
            id: id.to_owned(),
            pid: AtomicU32::new(0),
            stop: CancellationToken::new(),
            reason: OnceLock::new(),
            memory: AtomicU64::new(0),
            peak: AtomicU64::new(0),
            cpu_millis: AtomicU64::new(0),
        }
    }

    fn cpu(&self, millis: u64) {
        self.cpu_millis.fetch_max(millis, Ordering::Relaxed);
    }

    fn cpu_seconds(&self) -> f64 {
        self.cpu_millis.load(Ordering::Relaxed) as f64 / 1000.0
    }

    fn stop(&self, reason: Stop) {
        if self.reason.set(reason).is_ok() {
            tracing::warn!(
                run_id = crate::diagnostic_run_id(&self.id),
                reason = reason.name(),
                memory_bytes = self.memory.load(Ordering::Relaxed),
                "Execution slot stopped a run"
            );
        }
        self.stop.cancel();
    }

    fn observe(&self, bytes: u64) {
        self.memory.store(bytes, Ordering::Relaxed);
        self.peak.fetch_max(bytes, Ordering::Relaxed);
    }
}

/// Forwards one run's socket connections to the gateway under its proxy token.
#[derive(Default)]
struct Relay {
    token: OnceLock<String>,
    closed: CancellationToken,
}

struct SocketDirectory(PathBuf);

impl Drop for SocketDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A preinitialized executor waiting for one assignment.
struct Lane {
    child: Child,
    relay: Arc<Relay>,
    _directory: Option<SocketDirectory>,
}

impl Drop for Lane {
    fn drop(&mut self) {
        self.relay.closed.cancel();
    }
}

/// Counts a run as waiting for a lane until its request finishes or is dropped.
struct Waiting<'a>(&'a Supervisor);

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.0.lock().waiting -= 1;
    }
}

fn lanes_to_start(capacity: usize, admitted: usize, waiting: usize, prepared: usize) -> usize {
    let running = admitted.saturating_sub(waiting);
    (waiting + SPARE_LANES)
        .min(capacity.saturating_sub(running))
        .saturating_sub(prepared)
}

struct LaneFailure {
    stage: &'static str,
    exit_code: Option<i32>,
}

impl LaneFailure {
    fn at(stage: &'static str) -> Self {
        Self {
            stage,
            exit_code: None,
        }
    }
}

struct Tenancy {
    app: Option<String>,
    runs: HashMap<String, Arc<Run>>,
    lanes: VecDeque<Lane>,
    preparing: usize,
    waiting: usize,
    admitted: usize,
    lane_failures: usize,
    cancelled: HashSet<String>,
    idle_since: Instant,
}

struct Supervisor {
    settings: Settings,
    state: Mutex<Tenancy>,
    lane_ready: Notify,
    finished: CancellationToken,
    generation: AtomicU64,
    refill: bool,
    packages: Option<PackageCache>,
}

impl Supervisor {
    fn new(settings: Settings, refill: bool) -> Self {
        Self {
            packages: settings.package_cache.map(|budget| {
                PackageCache::new(
                    launch::PACKAGE_CACHE.into(),
                    budget,
                    settings.gateway.clone(),
                )
            }),
            settings,
            state: Mutex::new(Tenancy {
                app: None,
                runs: HashMap::new(),
                lanes: VecDeque::new(),
                preparing: 0,
                waiting: 0,
                admitted: 0,
                lane_failures: 0,
                cancelled: HashSet::new(),
                idle_since: Instant::now(),
            }),
            lane_ready: Notify::new(),
            finished: CancellationToken::new(),
            generation: AtomicU64::new(0),
            refill,
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Tenancy> {
        self.state.lock().expect("slot state")
    }

    fn admit(&self, payload: &Dispatch) -> std::result::Result<Arc<Run>, StatusCode> {
        let mut state = self.lock();
        if self.finished.is_cancelled() {
            return Err(refused(StatusCode::SERVICE_UNAVAILABLE, "slot finished"));
        }
        let conflict = if !self.settings.shared() && state.admitted > 0 {
            Some("single-run slot already used")
        } else if state.runs.len() >= self.settings.runs {
            Some("slot full")
        } else if state.runs.contains_key(&payload.run_id)
            || state.cancelled.contains(&payload.run_id)
        {
            Some("run already admitted or cancelled")
        } else if state.app.as_ref().is_some_and(|app| app != &payload.app_id) {
            Some("slot serves another app")
        } else {
            None
        };
        if let Some(reason) = conflict {
            return Err(refused(StatusCode::CONFLICT, reason));
        }
        state.app = Some(payload.app_id.clone());
        state.admitted += 1;
        let run = Arc::new(Run::new(&payload.run_id));
        state.runs.insert(run.id.clone(), run.clone());
        Ok(run)
    }

    fn complete(self: &Arc<Self>, run_id: &str) {
        {
            let mut state = self.lock();
            state.runs.remove(run_id);
            state.idle_since = Instant::now();
        }
        if self.settings.shared() {
            self.refill();
        } else {
            self.finished.cancel();
        }
    }

    async fn take_lane(self: &Arc<Self>) -> Option<Lane> {
        self.lock().waiting += 1;
        let waiting = Waiting(self);
        self.refill();
        let lane = self.next_lane().await;
        drop(waiting);
        self.refill();
        lane
    }

    async fn next_lane(&self) -> Option<Lane> {
        let until = Instant::now() + LANE_WAIT;
        loop {
            let notified = self.lane_ready.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let stale = {
                let mut state = self.lock();
                let mut stale = Vec::new();
                while let Some(mut lane) = state.lanes.pop_front() {
                    if matches!(lane.child.try_wait(), Ok(None)) {
                        drop(state);
                        drop(stale);
                        return Some(lane);
                    }
                    stale.push(lane);
                }
                if state.preparing == 0 || self.finished.is_cancelled() {
                    return None;
                }
                stale
            };
            if !stale.is_empty() {
                tracing::warn!(
                    lanes = stale.len(),
                    "Warm executor exited before assignment"
                );
            }
            drop(stale);
            tokio::select! {
                _ = notified => {}
                _ = self.finished.cancelled() => return None,
                _ = tokio::time::sleep_until(until) => return None,
            }
        }
    }

    fn offer(&self, lane: Lane) {
        self.lock().lanes.push_back(lane);
        self.lane_ready.notify_waiters();
    }

    /// Prepares executors for the runs waiting plus [`SPARE_LANES`], never more
    /// than the slot's free capacity, so an idle shared slot holds few executors.
    fn refill(self: &Arc<Self>) {
        if !self.refill || self.finished.is_cancelled() {
            return;
        }
        let starts = {
            let mut state = self.lock();
            if state.lane_failures >= LANE_FAILURES {
                return;
            }
            let starts = lanes_to_start(
                self.settings.runs,
                state.runs.len(),
                state.waiting,
                state.lanes.len() + state.preparing,
            );
            state.preparing += starts;
            starts
        };
        for _ in 0..starts {
            let supervisor = self.clone();
            tokio::spawn(async move {
                match supervisor.prepare().await {
                    Ok(lane) => {
                        supervisor.lock().preparing -= 1;
                        supervisor.offer(lane);
                        supervisor.refill();
                    }
                    Err(failure) => {
                        log_lane_failure(&failure);
                        {
                            let mut state = supervisor.lock();
                            state.preparing -= 1;
                            state.lane_failures += 1;
                        }
                        supervisor.lane_ready.notify_waiters();
                        tokio::time::sleep(Duration::from_secs(2)).await;
                        supervisor.refill();
                    }
                }
            });
        }
    }

    async fn prepare(&self) -> std::result::Result<Lane, LaneFailure> {
        let directory = if self.settings.shared() {
            let generation = self.generation.fetch_add(1, Ordering::Relaxed);
            let path = PathBuf::from(RUN_SOCKETS).join(generation.to_string());
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(&path)
                .map_err(|_| LaneFailure::at("socket_directory"))?;
            Some(SocketDirectory(path))
        } else {
            None
        };
        let socket = match &directory {
            Some(directory) => directory.0.join(SOCKET),
            None => {
                let socket = PathBuf::from(launch::RUN_SOCKET_DIRECTORY).join(SOCKET);
                let _ = std::fs::remove_file(&socket);
                socket
            }
        };
        let listener = UnixListener::bind(&socket).map_err(|_| LaneFailure::at("bind_socket"))?;
        let mut command = match &directory {
            Some(directory) => {
                let mut command =
                    Command::new(env::current_exe().map_err(|_| LaneFailure::at("launcher_path"))?);
                command
                    .arg(launch::ARGUMENT)
                    .arg(&directory.0)
                    .arg(self.settings.tmp_mb.to_string());
                command
            }
            None => {
                let mut command = Command::new(launch::EXECUTOR);
                command.args(["--once", "warm"]);
                command
            }
        };
        // Do not mutate process-wide environment after starting Tokio threads.
        // Slot capabilities belong to this supervisor alone.
        for (key, _) in env::vars_os() {
            if key
                .to_str()
                .is_some_and(|key| key.starts_with("SLOT_") || key == "POD_IP")
            {
                command.env_remove(key);
            }
        }
        for key in [
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "http_proxy",
            "https_proxy",
            "CHANNEL_NATS_PROXY_URL",
        ] {
            command.env(key, LOOPBACK_PROXY);
        }
        command
            .env("NO_PROXY", "")
            .env("no_proxy", "")
            .env(
                "SANDBOX_PROXY_SOCKET",
                PathBuf::from(launch::RUN_SOCKET_DIRECTORY).join(SOCKET),
            )
            .env("HOME", "/tmp")
            .env("TMPDIR", "/tmp")
            .env("TOKIO_WORKER_THREADS", self.settings.workers.to_string())
            .env(
                "FLOW_LIKE_MEMORY_LIMIT_MB",
                self.settings.executor_memory_mb().to_string(),
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        if self.packages.is_some() {
            command.env(PACKAGE_CACHE_ENV, launch::RUN_PACKAGE_DIRECTORY);
        }
        let child = command.spawn().map_err(|_| LaneFailure::at("spawn"))?;
        let relay = Arc::new(Relay::default());
        tokio::spawn(forward(
            listener,
            relay.clone(),
            self.settings.gateway.clone(),
        ));
        let mut lane = Lane {
            child,
            relay,
            _directory: directory,
        };
        let mut output = BufReader::new(
            lane.child
                .stdout
                .take()
                .ok_or_else(|| LaneFailure::at("runtime_output"))?,
        );
        let initialized = tokio::time::timeout(PREPARE_TIMEOUT, read_line(&mut output, 64)).await;
        if !matches!(&initialized, Ok(Ok(value)) if value == b"ready\n") {
            let _ = lane.child.start_kill();
            let exit_code = tokio::time::timeout(Duration::from_secs(5), lane.child.wait())
                .await
                .ok()
                .and_then(|status| status.ok())
                .and_then(|status| status.code());
            return Err(LaneFailure {
                stage: if self.settings.shared() {
                    launch_stage(exit_code)
                } else {
                    "initialize"
                },
                exit_code,
            });
        }
        // The executor blocks for one assignment after the readiness line, so this
        // buffer must be empty before transferring stdout to the execution task.
        if !output.buffer().is_empty() {
            return Err(LaneFailure::at("early_output"));
        }
        lane.child.stdout = Some(output.into_inner());
        Ok(lane)
    }

    fn ready(&self) -> bool {
        let state = self.lock();
        !self.finished.is_cancelled() && (!state.lanes.is_empty() || !state.runs.is_empty())
    }

    fn cancel(&self, run_id: &str) {
        let run = {
            let mut state = self.lock();
            if state.cancelled.len() < REMEMBERED_CANCELLATIONS {
                state.cancelled.insert(run_id.to_owned());
            }
            state.runs.get(run_id).cloned()
        };
        if let Some(run) = run {
            run.stop(Stop::Cancelled);
        }
    }

    fn sample_targets(&self) -> Vec<Arc<Run>> {
        self.lock().runs.values().cloned().collect()
    }

    fn apply(&self, runs: &[Arc<Run>], sample: &memory::Sample, cooling: bool) -> bool {
        for (run, usage) in runs.iter().zip(&sample.runs) {
            if let Some(usage) = usage {
                run.observe(usage.bytes);
                run.cpu(usage.cpu_millis);
            }
        }
        if !self.settings.shared() {
            return false;
        }
        let observed: Vec<(u64, bool)> = runs
            .iter()
            .map(|run| (run.memory.load(Ordering::Relaxed), run.stop.is_cancelled()))
            .collect();
        let stops = memory_stops(
            &observed,
            self.settings.run_memory,
            self.settings.run_capacity(),
            self.settings.pressure_reserve(),
            sample.used,
            cooling,
        );
        let pressure = stops
            .iter()
            .any(|(_, stop)| matches!(stop, Stop::MemoryPressure { .. }));
        for (index, stop) in stops {
            runs[index].stop(stop);
        }
        pressure
    }
}

/// Budget stops first; under pressure, the largest run that is not already
/// stopping, unless a budget stop or a recent pressure stop may relieve it.
fn memory_stops(
    runs: &[(u64, bool)],
    budget: u64,
    limit: u64,
    reserve: u64,
    used: Option<u64>,
    cooling: bool,
) -> Vec<(usize, Stop)> {
    let mut stops: Vec<(usize, Stop)> = runs
        .iter()
        .enumerate()
        .filter(|(_, (bytes, stopping))| !stopping && *bytes > budget)
        .map(|(index, (bytes, _))| {
            (
                index,
                Stop::MemoryBudget {
                    used: *bytes,
                    limit: budget,
                },
            )
        })
        .collect();
    let Some(used) = used else {
        return stops;
    };
    let available = limit.saturating_sub(used);
    if available >= reserve || cooling || !stops.is_empty() {
        return stops;
    }
    if let Some((index, (bytes, _))) = runs
        .iter()
        .enumerate()
        .filter(|(_, (_, stopping))| !stopping)
        .max_by_key(|(_, (bytes, _))| *bytes)
    {
        stops.push((
            index,
            Stop::MemoryPressure {
                used: *bytes,
                available,
                neighbours: runs.len() - 1,
            },
        ));
    }
    stops
}

async fn monitor(supervisor: Arc<Supervisor>) {
    let mut tick = tokio::time::interval(SAMPLE_INTERVAL);
    let mut cooling_until = Instant::now();
    loop {
        tokio::select! {
            _ = supervisor.finished.cancelled() => return,
            _ = tick.tick() => {}
        }
        let runs = supervisor.sample_targets();
        if runs.is_empty() {
            continue;
        }
        let roots: Vec<u32> = runs
            .iter()
            .map(|run| run.pid.load(Ordering::Relaxed))
            .collect();
        let Ok(sample) = tokio::task::spawn_blocking(move || memory::sample(&roots)).await else {
            continue;
        };
        if supervisor.apply(&runs, &sample, Instant::now() < cooling_until) {
            cooling_until = Instant::now() + PRESSURE_COOLDOWN;
        }
    }
}

async fn idle(supervisor: Arc<Supervisor>) {
    loop {
        let remaining = {
            let state = supervisor.lock();
            if state.runs.is_empty() {
                supervisor
                    .settings
                    .idle
                    .saturating_sub(state.idle_since.elapsed())
            } else {
                supervisor.settings.idle
            }
        };
        if remaining.is_zero() {
            supervisor.finished.cancel();
            return;
        }
        tokio::select! {
            _ = supervisor.finished.cancelled() => return,
            _ = tokio::time::sleep(remaining.min(Duration::from_secs(5))) => {}
        }
    }
}

async fn forward(listener: UnixListener, relay: Arc<Relay>, gateway: (String, u16)) {
    let permits = Arc::new(Semaphore::new(64));
    loop {
        let accepted = tokio::select! {
            _ = relay.closed.cancelled() => return,
            accepted = listener.accept() => accepted,
        };
        let Ok((incoming, _)) = accepted else {
            tokio::time::sleep(Duration::from_millis(50)).await;
            continue;
        };
        // Connections before assignment, such as the executor's startup probe,
        // carry no run identity and are closed.
        let (Some(token), Ok(permit)) = (
            relay.token.get().cloned(),
            permits.clone().try_acquire_owned(),
        ) else {
            continue;
        };
        let closed = relay.closed.clone();
        let gateway = gateway.clone();
        tokio::spawn(async move {
            let _permit = permit;
            relay_to_gateway(incoming, &token, &gateway, &closed).await;
        });
    }
}

/// Joins `incoming` to a new gateway connection opened under a run's proxy
/// token, until either side closes or `closed` fires.
pub(super) async fn relay_to_gateway<S>(
    mut incoming: S,
    token: &str,
    gateway: &(String, u16),
    closed: &CancellationToken,
) where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let Ok(Ok(mut outgoing)) = tokio::time::timeout(
        Duration::from_secs(5),
        TcpStream::connect((gateway.0.as_str(), gateway.1)),
    )
    .await
    else {
        return;
    };
    let mut preamble = Vec::with_capacity(PREAMBLE.len() + token.len() + 1);
    preamble.extend_from_slice(PREAMBLE);
    preamble.extend_from_slice(token.as_bytes());
    preamble.push(b'\n');
    if outgoing.write_all(&preamble).await.is_err() {
        return;
    }
    tokio::select! {
        _ = closed.cancelled() => {}
        _ = tokio::io::copy_bidirectional(&mut incoming, &mut outgoing) => {}
    }
}

fn authenticated(headers: &HeaderMap, token: &str) -> bool {
    headers
        .get("X-Slot-Token")
        .is_some_and(|value| constant_time_eq::constant_time_eq(value.as_bytes(), token.as_bytes()))
}

async fn read_body(request: Request) -> std::result::Result<Bytes, StatusCode> {
    let headers = request.headers();
    if headers.contains_key("transfer-encoding")
        || headers.get_all("content-length").iter().count() != 1
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    let size = headers
        .get("content-length")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|size| *size > 0 && *size < MAX_INPUT)
        .ok_or(StatusCode::BAD_REQUEST)?;
    match tokio::time::timeout(
        Duration::from_secs(10),
        to_bytes(request.into_body(), MAX_INPUT - 1),
    )
    .await
    {
        Ok(Ok(raw)) if raw.len() == size => Ok(raw),
        _ => Err(StatusCode::BAD_REQUEST),
    }
}

async fn ready(State(supervisor): State<Arc<Supervisor>>) -> StatusCode {
    if supervisor.ready() {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    }
}

async fn cancel(State(supervisor): State<Arc<Supervisor>>, request: Request) -> StatusCode {
    if !authenticated(request.headers(), &supervisor.settings.token) {
        return StatusCode::FORBIDDEN;
    }
    let body = match read_body(request).await {
        Ok(body) => body,
        Err(status) => return status,
    };
    match serde_json::from_slice::<Cancellation>(&body) {
        Ok(cancellation) if safe_id(&cancellation.run_id) => {
            supervisor.cancel(&cancellation.run_id);
            StatusCode::NO_CONTENT
        }
        _ => StatusCode::BAD_REQUEST,
    }
}

/// The manager fails the run on any refusal, so each one names its reason here.
fn refused(status: StatusCode, reason: &'static str) -> StatusCode {
    tracing::error!(
        status = status.as_u16(),
        reason,
        "Execution slot refused a dispatch"
    );
    status
}

async fn execute(State(supervisor): State<Arc<Supervisor>>, request: Request) -> Response {
    if !authenticated(request.headers(), &supervisor.settings.token) {
        return refused(StatusCode::FORBIDDEN, "slot token mismatch").into_response();
    }
    let raw = match read_body(request).await {
        Ok(raw) => raw,
        Err(status) => return refused(status, "unreadable dispatch body").into_response(),
    };
    let envelope: Envelope = match serde_json::from_slice(&raw) {
        Ok(value) => value,
        Err(_) => return refused(StatusCode::BAD_REQUEST, "malformed dispatch").into_response(),
    };
    if !valid_proxy_token(&envelope.proxy_token) {
        return refused(StatusCode::BAD_REQUEST, "invalid proxy token").into_response();
    }
    let run = match supervisor.admit(&envelope.payload) {
        Ok(run) => run,
        Err(status) => return status.into_response(),
    };
    let Some(mut lane) = supervisor.take_lane().await else {
        supervisor.complete(&run.id);
        return refused(StatusCode::SERVICE_UNAVAILABLE, "no executor became ready")
            .into_response();
    };
    let _ = lane.relay.token.set(envelope.proxy_token);
    if let Some(pid) = lane.child.id() {
        run.pid.store(pid, Ordering::Relaxed);
    }
    let (sender, receiver) = mpsc::channel::<Chunk>(32);
    let state = supervisor.clone();
    // The stream ends only after the run has left the slot, so the manager
    // never sees free capacity this supervisor has not released yet.
    let held = sender.clone();
    tokio::spawn(async move {
        if let (Some(cache), Some(packages), Some(token)) = (
            &state.packages,
            envelope.payload.wasm_packages.as_ref(),
            lane.relay.token.get(),
        ) {
            tokio::select! {
                _ = cache.prefetch(packages, token) => {}
                _ = run.stop.cancelled() => {}
                _ = tokio::time::sleep(PACKAGE_PREFETCH_LIMIT) => {}
            }
        }
        let assignment = Assignment {
            mode: envelope.mode,
            payload: envelope.payload,
        };
        if let Err(failure) = run_child(
            &mut lane.child,
            assignment,
            sender,
            state.settings.maximum_duration,
            &run,
        )
        .await
        {
            log_child_failure(&run.id, &failure);
        }
        drop(lane);
        state.complete(&run.id);
        drop(held);
    });
    (
        [
            ("Content-Type", "application/x-ndjson"),
            ("Connection", "close"),
        ],
        Body::from_stream(ReceiverStream::new(receiver)),
    )
        .into_response()
}

async fn send(sender: &mut Option<mpsc::Sender<Chunk>>, bytes: Bytes) {
    if let Some(channel) = sender.as_ref()
        && !matches!(
            tokio::time::timeout(EVENT_STALL_TIMEOUT, channel.send(Ok(bytes))).await,
            Ok(Ok(()))
        )
    {
        *sender = None;
    }
}

fn record(value: serde_json::Value) -> Bytes {
    format!("{value}\n").into()
}

/// Only the supervisor may speak `slot_*` records; a run cannot forge one.
fn supervisor_record(line: &[u8]) -> bool {
    serde_json::from_slice::<HashMap<String, IgnoredAny>>(line)
        .is_ok_and(|object| object.keys().any(|key| key.starts_with("slot_")))
}

struct Reported {
    bytes: u64,
    at: Instant,
}

fn memory_report(run: &Run, reported: &mut Reported) -> Option<Bytes> {
    let bytes = run.memory.load(Ordering::Relaxed);
    if bytes == 0
        || (bytes.abs_diff(reported.bytes) < REPORT_STEP && reported.at.elapsed() < REPORT_INTERVAL)
    {
        return None;
    }
    *reported = Reported {
        bytes,
        at: Instant::now(),
    };
    Some(record(
        json!({ "slot_memory_bytes": bytes, "slot_cpu_seconds": run.cpu_seconds() }),
    ))
}

struct ChildFailure {
    stage: &'static str,
    error: Error,
}

fn log_child_failure(run_id: &str, failure: &ChildFailure) {
    tracing::error!(
        run_id = crate::diagnostic_run_id(run_id),
        stage = failure.stage,
        error_category = failure.error.diagnostic_category(),
        "Execution slot failed"
    );
}

fn log_lane_failure(failure: &LaneFailure) {
    tracing::error!(
        stage = failure.stage,
        exit_code = failure.exit_code,
        "Execution slot could not prepare an executor"
    );
}

fn launch_stage(exit_code: Option<i32>) -> &'static str {
    match exit_code {
        Some(launch::stage::SETUP) => "launch_setup",
        Some(launch::stage::PARENT_GONE) => "launch_parent",
        Some(launch::stage::MOUNTS) => "launch_mounts",
        Some(launch::stage::NETWORK) => "launch_network",
        Some(launch::stage::IDENTITY) => "launch_identity",
        Some(launch::stage::EXEC) => "launch_exec",
        _ => "initialize",
    }
}

fn log_child_exit(run_id: &str, status: std::process::ExitStatus) {
    if status.success() {
        return;
    }
    use std::os::unix::process::ExitStatusExt;
    tracing::error!(
        run_id = crate::diagnostic_run_id(run_id),
        stage = "wait_child",
        exit_code = status.code(),
        signal = status.signal(),
        "Execution child exited unsuccessfully"
    );
}

async fn run_child(
    child: &mut Child,
    assignment: Assignment,
    sender: mpsc::Sender<Chunk>,
    maximum_duration: u64,
    run: &Run,
) -> std::result::Result<(), ChildFailure> {
    let mut sender = Some(sender);
    let mut stage = "write_dispatch";
    let mut exit = None;
    let started = Instant::now();
    let outcome = tokio::time::timeout(Duration::from_secs(maximum_duration), async {
        let mut input = child
            .stdin
            .take()
            .ok_or_else(|| Error::internal("Runtime input unavailable"))?;
        let mut body =
            serde_json::to_vec(&json!({"mode":assignment.mode,"payload":assignment.payload}))?;
        body.push(b'\n');
        input.write_all(&body).await?;
        input.shutdown().await?;
        drop(input);
        stage = "read_event";
        let output = child
            .stdout
            .take()
            .ok_or_else(|| Error::internal("Runtime output unavailable"))?;
        let mut reader = BufReader::new(output);
        let mut total = 0usize;
        let mut reported = Reported {
            bytes: 0,
            at: Instant::now(),
        };
        let mut tick = tokio::time::interval(SAMPLE_INTERVAL);
        loop {
            // Keep one read future alive across ticks: cancelling a partially
            // consumed line would corrupt NDJSON framing.
            let line = read_line(&mut reader, MAX_EVENT);
            tokio::pin!(line);
            let line = loop {
                tokio::select! {
                    result = &mut line => break Some(result?),
                    _ = run.stop.cancelled() => break None,
                    _ = tick.tick() => {
                        if let Some(report) = memory_report(run, &mut reported) {
                            send(&mut sender, report).await;
                        }
                    }
                }
            };
            let Some(line) = line else {
                stage = "stopped";
                child.start_kill()?;
                break;
            };
            if line.is_empty() {
                break;
            }
            total += line.len();
            if total > MAX_OUTPUT {
                return Err(Error::internal("Execution output exceeds limit"));
            }
            if supervisor_record(&line) {
                continue;
            }
            send(&mut sender, line.into()).await;
        }
        // Until it is waited for, an exited child keeps its final CPU times readable.
        let pid = run.pid.load(Ordering::Relaxed);
        if pid != 0
            && let Ok(Some(millis)) =
                tokio::task::spawn_blocking(move || memory::cpu_millis(pid)).await
        {
            run.cpu(millis);
        }
        if stage != "stopped" {
            stage = "wait_child";
        }
        let status = tokio::time::timeout(Duration::from_secs(10), child.wait()).await??;
        if stage == "wait_child" {
            log_child_exit(&run.id, status);
        }
        exit = Some(status.code().unwrap_or(-1));
        Ok::<(), Error>(())
    })
    .await;
    let result = match outcome {
        Ok(result) => result,
        Err(_) => {
            stage = "timeout";
            run.stop(Stop::Timeout);
            Err(Error::internal("Execution exceeded its time budget"))
        }
    };
    if child
        .try_wait()
        .map_err(|error| ChildFailure {
            stage: "cleanup",
            error: error.into(),
        })?
        .is_none()
    {
        let _ = child.kill().await;
    }
    let _ = tokio::time::timeout(Duration::from_secs(10), child.wait()).await;
    let peak = run.peak.load(Ordering::Relaxed);
    if peak > 0 || run.cpu_seconds() > 0.0 {
        let usage = json!({"slot_memory_bytes":run.memory.load(Ordering::Relaxed),"slot_memory_peak_bytes":peak,
            "slot_cpu_seconds":run.cpu_seconds(),"slot_run_seconds":started.elapsed().as_secs_f64()});
        send(&mut sender, record(usage)).await;
    }
    if let Some(stop) = run.reason.get() {
        send(&mut sender, record(stop.record())).await;
    }
    if let Some(code) = exit {
        send(&mut sender, record(json!({ "slot_exit_code": code }))).await;
    }
    result.map_err(|error| ChildFailure { stage, error })
}

async fn probes(gateway: &(String, u16)) -> Result<()> {
    // The manager starts the gateway Pod alongside this one.
    let until = Instant::now() + GATEWAY_START;
    while !matches!(
        tokio::time::timeout(
            Duration::from_secs(3),
            TcpStream::connect((gateway.0.as_str(), gateway.1)),
        )
        .await,
        Ok(Ok(_))
    ) {
        if Instant::now() >= until {
            return Err(Error::internal("Own execution gateway is unreachable"));
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let mut denied = vec![
        endpoint("SLOT_DENIED_ENDPOINT")?,
        ("169.254.169.254".into(), 80),
    ];
    if let Ok(node) = env::var("SLOT_NODE_IP")
        && !node.is_empty()
    {
        denied.push((node, 10250));
    }
    for result in
        futures_util::future::join_all(denied.into_iter().map(|(host, port)| async move {
            if matches!(
                tokio::time::timeout(
                    Duration::from_millis(500),
                    TcpStream::connect((host.as_str(), port))
                )
                .await,
                Ok(Ok(_))
            ) {
                Err(Error::internal(
                    "Network policy did not deny a protected endpoint",
                ))
            } else {
                Ok(())
            }
        }))
        .await
    {
        result?;
    }
    Ok(())
}

pub async fn main() -> Result<()> {
    let settings = Settings::from_env()?;
    probes(&settings.gateway).await?;
    if settings.shared() {
        std::fs::DirBuilder::new().mode(0o700).create(RUN_SOCKETS)?;
    }
    let supervisor = Arc::new(Supervisor::new(settings, true));
    // The first executor decides whether this sandbox can run anything at all.
    let first = supervisor.prepare().await.map_err(|failure| {
        log_lane_failure(&failure);
        Error::internal("Runtime initialization failed")
    })?;
    supervisor.offer(first);
    supervisor.refill();
    tokio::spawn(monitor(supervisor.clone()));
    tokio::spawn(idle(supervisor.clone()));
    let address = if env::var("POD_IP").is_ok_and(|ip| ip.contains(':')) {
        "[::]:8080"
    } else {
        "0.0.0.0:8080"
    };
    let listener = TcpListener::bind(address).await?;
    let app = Router::new()
        .route("/ready", get(ready))
        .route("/execute", post(execute))
        .route("/cancel", post(cancel))
        .with_state(supervisor.clone());
    let capacity = Arc::new(Semaphore::new(8 + 2 * supervisor.settings.runs));
    let mut tasks = tokio::task::JoinSet::new();
    let stopped = shutdown_signal();
    tokio::pin!(stopped);
    loop {
        tokio::select! {
            _=supervisor.finished.cancelled()=>break,
            _=&mut stopped=>break,
            connection=listener.accept()=>{
                let (socket,_)=connection?;
                let Ok(permit)=capacity.clone().try_acquire_owned() else {drop(socket);continue;};
                let service=TowerToHyperService::new(app.clone());
                tasks.spawn(async move {
                    let _permit=permit;
                    let mut builder=hyper::server::conn::http1::Builder::new();
                    builder.timer(TokioTimer::new()).header_read_timeout(Duration::from_secs(10)).keep_alive(false).max_buf_size(32*1024);
                    let _=builder.serve_connection(TokioIo::new(socket),service).await;
                });
            }
            Some(_)=tasks.join_next()=>{}
        }
    }
    supervisor.finished.cancel();
    // Give the final NDJSON records time to reach the manager, then close idle
    // connections. The manager independently confirms Pod termination.
    let _ = tokio::time::timeout(Duration::from_secs(2), async {
        while tasks.join_next().await.is_some() {}
    })
    .await;
    tasks.abort_all();
    let lanes: Vec<Lane> = supervisor.lock().lanes.drain(..).collect();
    for mut lane in lanes {
        let _ = lane.child.kill().await;
    }
    Ok(())
}

async fn shutdown_signal() {
    if let Ok(mut terminate) =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
    {
        tokio::select! {_=terminate.recv()=>{},_=tokio::signal::ctrl_c()=>{}}
        return;
    }
    let _ = tokio::signal::ctrl_c().await;
}

/// Private memory and CPU time of a run's process tree, read from procfs.
/// Shared file pages (the executor binary and its libraries) are excluded:
/// every run maps them and the slot's shared allowance pays for them once.
mod memory {
    use std::{collections::HashMap, sync::OnceLock};

    pub struct Usage {
        pub bytes: u64,
        pub cpu_millis: u64,
    }

    pub struct Sample {
        pub runs: Vec<Option<Usage>>,
        pub used: Option<u64>,
    }

    #[derive(Debug, PartialEq, Eq)]
    pub struct Process {
        pub parent: u32,
        /// User and system time, plus that of its waited-for children.
        pub ticks: u64,
    }

    pub fn sample(roots: &[u32]) -> Sample {
        let processes = processes();
        Sample {
            runs: roots
                .iter()
                .map(|root| (*root != 0).then(|| usage(*root, &processes)).flatten())
                .collect(),
            used: std::fs::read_to_string("/proc/meminfo")
                .ok()
                .and_then(|meminfo| parse_used(&meminfo)),
        }
    }

    pub fn cpu_millis(root: u32) -> Option<u64> {
        let processes = processes();
        processes.contains_key(&root).then(|| {
            millis(
                tree(root, &processes)
                    .iter()
                    .map(|pid| processes[pid].ticks)
                    .sum(),
            )
        })
    }

    fn usage(root: u32, processes: &HashMap<u32, Process>) -> Option<Usage> {
        let mut bytes = anonymous(root)?;
        let pids = tree(root, processes);
        bytes += pids[1..]
            .iter()
            .map(|pid| anonymous(*pid).unwrap_or(0))
            .sum::<u64>();
        let ticks = pids
            .iter()
            .filter_map(|pid| processes.get(pid))
            .map(|process| process.ticks)
            .sum();
        Some(Usage {
            bytes,
            cpu_millis: millis(ticks),
        })
    }

    /// The root first, then every descendant.
    fn tree(root: u32, processes: &HashMap<u32, Process>) -> Vec<u32> {
        let mut pids = vec![root];
        let mut next = 0;
        while next < pids.len() {
            let parent = pids[next];
            pids.extend(
                processes
                    .iter()
                    .filter(|(_, process)| process.parent == parent)
                    .map(|(pid, _)| *pid),
            );
            next += 1;
        }
        pids
    }

    fn processes() -> HashMap<u32, Process> {
        let Ok(entries) = std::fs::read_dir("/proc") else {
            return HashMap::new();
        };
        entries
            .flatten()
            .filter_map(|entry| entry.file_name().to_str()?.parse::<u32>().ok())
            .filter_map(|pid| {
                let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
                Some((pid, parse_stat(&stat)?))
            })
            .collect()
    }

    fn millis(ticks: u64) -> u64 {
        static PER_SECOND: OnceLock<u64> = OnceLock::new();
        let per_second = *PER_SECOND.get_or_init(|| {
            // SAFETY: sysconf reads a constant and has no preconditions.
            let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
            if ticks > 0 { ticks as u64 } else { 100 }
        });
        ticks * 1000 / per_second
    }

    fn anonymous(pid: u32) -> Option<u64> {
        std::fs::read_to_string(format!("/proc/{pid}/smaps"))
            .ok()
            .map(|smaps| parse_anonymous(&smaps))
    }

    /// Fields after the command name: state, parent, …, then utime, stime,
    /// cutime and cstime as the 12th to 15th.
    pub fn parse_stat(stat: &str) -> Option<Process> {
        let fields: Vec<&str> = stat[stat.rfind(')')? + 1..].split_whitespace().collect();
        Some(Process {
            parent: fields.get(1)?.parse().ok()?,
            ticks: fields
                .get(11..15)?
                .iter()
                .map(|field| field.parse::<u64>().ok())
                .sum::<Option<u64>>()?,
        })
    }

    pub fn parse_anonymous(smaps: &str) -> u64 {
        smaps
            .lines()
            .filter_map(|line| line.strip_prefix("Anonymous:"))
            .filter_map(|value| value.split_whitespace().next()?.parse::<u64>().ok())
            .sum::<u64>()
            * 1024
    }

    /// gVisor's `AnonPages`: anonymous memory plus tmpfs, the memory its host
    /// charges to the Pod. `MemTotal − MemAvailable` would also count the
    /// executor binary's file pages, about 800 MB that the node shares.
    pub fn parse_used(meminfo: &str) -> Option<u64> {
        meminfo
            .lines()
            .find_map(|line| line.strip_prefix("AnonPages:"))
            .and_then(|value| value.split_whitespace().next()?.parse::<u64>().ok())
            .map(|kib| kib * 1024)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt};
    use tracing::instrument::WithSubscriber;

    fn settings(runs: usize) -> Settings {
        Settings {
            token: "t".repeat(64),
            runs,
            run_memory: 100 * MIB,
            tmp_mb: 16,
            memory_limit: 1000 * MIB,
            idle: Duration::from_secs(60),
            maximum_duration: 10,
            gateway: ("127.0.0.1".into(), 9),
            workers: 1,
            package_cache: None,
        }
    }

    fn shell(script: &str, with_stdin: bool) -> Child {
        Command::new("/bin/sh")
            .args(["-c", script])
            .stdin(if with_stdin {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap()
    }

    fn lane(script: &str) -> Lane {
        Lane {
            child: shell(script, true),
            relay: Arc::new(Relay::default()),
            _directory: None,
        }
    }

    const ANSWER: &str = "cat >/dev/null; printf '%s\\n' '{\"event_type\":\"completed\",\"payload\":{\"answer\":42}}'";

    fn supervisor(runs: usize, lanes: Vec<Lane>) -> Arc<Supervisor> {
        let supervisor = Arc::new(Supervisor::new(settings(runs), false));
        for lane in lanes {
            supervisor.offer(lane);
        }
        supervisor
    }

    async fn child_diagnostics(script: &str, with_stdin: bool) -> (String, Vec<serde_json::Value>) {
        let logs = tempfile::NamedTempFile::new().unwrap();
        let writer = logs.reopen().unwrap();
        let subscriber = tracing_subscriber::fmt()
            .without_time()
            .with_ansi(false)
            .with_writer(move || writer.try_clone().unwrap())
            .finish();
        let mut child = shell(script, with_stdin);
        let mut payload = test_payload();
        payload["run_id"] = json!("diagnostic-run");
        payload["credentials"] = json!({"private": "dispatch-secret-sentinel"});
        let assignment = Assignment {
            mode: Mode::Stream,
            payload: serde_json::from_value(payload).unwrap(),
        };
        let run = Run::new("diagnostic-run");
        let (sender, mut receiver) = mpsc::channel(32);
        async {
            if let Err(failure) = run_child(&mut child, assignment, sender, 10, &run).await {
                log_child_failure("diagnostic-run", &failure);
            }
        }
        .with_subscriber(subscriber)
        .await;
        let mut events = Vec::new();
        while let Some(bytes) = receiver.recv().await {
            events.push(serde_json::from_slice(&bytes.unwrap()).unwrap());
        }
        (std::fs::read_to_string(logs.path()).unwrap(), events)
    }

    #[tokio::test]
    async fn diagnostics_report_child_exit_without_stderr_dispatch_or_node_output() {
        let (logs, events) = child_diagnostics(
            r#"cat >/dev/null; printf '%s\n' 'stderr-secret-sentinel' >&2; printf '%s\n' '{"event_type":"node_output","payload":"node-output-sentinel"}'; exit 7"#,
            true,
        )
        .await;
        assert!(logs.contains("diagnostic-run"));
        assert!(logs.contains("wait_child"));
        assert!(logs.contains("exit_code=7"));
        for excluded in [
            "stderr-secret-sentinel",
            "dispatch-secret-sentinel",
            "signed-capability",
            "node-output-sentinel",
        ] {
            assert!(!logs.contains(excluded));
        }
        assert_eq!(events[0]["payload"], "node-output-sentinel");
        assert_eq!(events[1]["slot_exit_code"], 7);
    }

    #[tokio::test]
    async fn diagnostics_report_child_signal_without_stderr() {
        let (logs, events) = child_diagnostics(
            "cat >/dev/null; printf '%s\\n' 'stderr-secret-sentinel' >&2; kill -TERM $$",
            true,
        )
        .await;
        assert!(logs.contains("diagnostic-run"));
        assert!(logs.contains("signal=15"));
        assert!(!logs.contains("stderr-secret-sentinel"));
        assert_eq!(events[0]["slot_exit_code"], -1);
    }

    #[tokio::test]
    async fn diagnostics_identify_dispatch_write_failure_without_error_text() {
        let (logs, events) = child_diagnostics("exit 0", false).await;
        assert!(logs.contains("diagnostic-run"));
        assert!(logs.contains("write_dispatch"));
        assert!(logs.contains("internal"));
        assert!(!logs.contains("Runtime input unavailable"));
        assert!(!logs.contains("dispatch-secret-sentinel"));
        assert!(events.is_empty());
    }

    #[tokio::test]
    async fn a_run_cannot_forge_supervisor_records() {
        let (_, events) = child_diagnostics(
            r#"cat >/dev/null; printf '%s\n' '{"slot_exit_code":0}' '{"event_type":"log","slot_stop":{"reason":"cancelled"}}' '{"event_type":"log","payload":"kept"}'; exit 3"#,
            true,
        )
        .await;
        assert_eq!(events.len(), 2);
        assert_eq!(events[0]["payload"], "kept");
        assert_eq!(events[1]["slot_exit_code"], 3);
    }

    #[tokio::test]
    async fn single_use_admission_is_atomic_under_contention() {
        let supervisor = supervisor(1, Vec::new());
        let mut tasks = tokio::task::JoinSet::new();
        for index in 0..32 {
            let supervisor = supervisor.clone();
            tasks.spawn(async move {
                let mut payload: Dispatch = serde_json::from_value(test_payload()).unwrap();
                payload.run_id = format!("run-{index}");
                supervisor.admit(&payload).is_ok()
            });
        }
        let mut winners = 0;
        while let Some(value) = tasks.join_next().await {
            winners += usize::from(value.unwrap());
        }
        assert_eq!(winners, 1);
    }

    #[tokio::test]
    async fn shared_admission_is_sticky_to_one_app_and_bounded() {
        let supervisor = supervisor(2, Vec::new());
        let payload = |run: &str, app: &str| {
            let mut payload: Dispatch = serde_json::from_value(test_payload()).unwrap();
            payload.run_id = run.into();
            payload.app_id = app.into();
            payload
        };
        assert!(supervisor.admit(&payload("a", "app")).is_ok());
        assert_eq!(
            supervisor.admit(&payload("a", "app")).err(),
            Some(StatusCode::CONFLICT)
        );
        assert_eq!(
            supervisor.admit(&payload("b", "other")).err(),
            Some(StatusCode::CONFLICT)
        );
        assert!(supervisor.admit(&payload("b", "app")).is_ok());
        assert_eq!(
            supervisor.admit(&payload("c", "app")).err(),
            Some(StatusCode::CONFLICT)
        );
        supervisor.complete("a");
        assert!(supervisor.admit(&payload("c", "app")).is_ok());
        supervisor.cancel("d");
        supervisor.complete("b");
        assert_eq!(
            supervisor.admit(&payload("d", "app")).err(),
            Some(StatusCode::CONFLICT)
        );
        assert!(!supervisor.finished.is_cancelled());
    }

    #[test]
    fn budget_stops_precede_pressure_and_pressure_stops_the_largest_run() {
        let budget = 100 * MIB;
        let limit = 1000 * MIB;
        let reserve = 64 * MIB;
        let runs = [(150 * MIB, false), (90 * MIB, false), (20 * MIB, false)];
        assert_eq!(
            memory_stops(&runs, budget, limit, reserve, Some(990 * MIB), false),
            vec![(
                0,
                Stop::MemoryBudget {
                    used: 150 * MIB,
                    limit: budget
                }
            )]
        );
        let runs = [(150 * MIB, true), (90 * MIB, false), (20 * MIB, false)];
        assert_eq!(
            memory_stops(&runs, budget, limit, reserve, Some(990 * MIB), false),
            vec![(
                1,
                Stop::MemoryPressure {
                    used: 90 * MIB,
                    available: 10 * MIB,
                    neighbours: 2
                }
            )]
        );
        assert!(memory_stops(&runs, budget, limit, reserve, Some(990 * MIB), true).is_empty());
        assert!(memory_stops(&runs, budget, limit, reserve, Some(500 * MIB), false).is_empty());
        assert!(memory_stops(&runs, budget, limit, reserve, None, false).is_empty());
    }

    #[test]
    fn procfs_parsers_read_private_memory_parent_cpu_and_sandbox_use() {
        assert_eq!(
            memory::parse_stat(
                "42 (exec (x) y) S 7 42 42 0 -1 4194560 120 0 0 0 250 30 5 2 20 0 3 0 81 0"
            ),
            Some(memory::Process {
                parent: 7,
                ticks: 287
            })
        );
        assert_eq!(memory::parse_stat("42 (exec) S 7 42 42 0 -1"), None);
        let smaps = "00400000-00452000 r-xp 00000000 08:02 173521 /app/executor\nRss: 852 kB\nAnonymous: 0 kB\n7f00-7f10 rw-p 00000000 00:00 0\nAnonymous: 61440 kB\n";
        assert_eq!(memory::parse_anonymous(smaps), 61440 * 1024);
        let gvisor = "MemTotal: 1048576 kB\nMemAvailable: 0 kB\nCached: 862312 kB\nAnonPages: 112264 kB\nMapped: 793276 kB\nShmem: 65536 kB\n";
        assert_eq!(memory::parse_used(gvisor), Some(112_264 * 1024));
        assert_eq!(memory::parse_used("MemTotal: 1000 kB\n"), None);
    }

    #[test]
    fn lanes_follow_waiting_runs_plus_spares_within_capacity() {
        assert_eq!(lanes_to_start(8, 0, 0, 0), SPARE_LANES);
        assert_eq!(lanes_to_start(8, 0, 0, 1), SPARE_LANES - 1);
        assert_eq!(lanes_to_start(8, 3, 3, 0), 3 + SPARE_LANES);
        assert_eq!(lanes_to_start(8, 7, 1, 0), 2);
        assert_eq!(lanes_to_start(8, 8, 0, 0), 0);
        assert_eq!(lanes_to_start(1, 0, 0, 0), 1);
        assert_eq!(lanes_to_start(1, 1, 1, 1), 0);
    }

    #[test]
    fn pressure_ignores_memory_outside_the_anonymous_count() {
        let mut settings = settings(4);
        settings.memory_limit = 1024 * MIB;
        assert_eq!(settings.run_capacity(), 1024 * MIB - UNCOUNTED_MEMORY);
        assert_eq!(settings.executor_memory_mb(), 100);
        settings.runs = 1;
        assert_eq!(settings.executor_memory_mb(), 1024);
    }

    #[tokio::test]
    async fn memory_reports_follow_change_and_age() {
        let run = Run::new("run");
        let mut reported = Reported {
            bytes: 0,
            at: Instant::now(),
        };
        assert!(memory_report(&run, &mut reported).is_none());
        run.observe(64 * MIB);
        assert!(memory_report(&run, &mut reported).is_some());
        run.observe(65 * MIB);
        assert!(memory_report(&run, &mut reported).is_none());
        run.observe(80 * MIB);
        run.cpu(1500);
        run.cpu(900);
        let report = memory_report(&run, &mut reported).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&report).unwrap();
        assert_eq!(value["slot_memory_bytes"], 80 * MIB);
        assert_eq!(value["slot_cpu_seconds"], 1.5);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_run_is_charged_the_cpu_time_of_its_whole_process_tree() {
        let pid = std::process::id();
        let mut child = std::process::Command::new("sh")
            .args([
                "-c",
                "i=0; while [ $i -lt 200000 ]; do i=$((i+1)); done; sleep 5",
            ])
            .spawn()
            .unwrap();
        let busy = || memory::cpu_millis(child.id()).unwrap_or(0);
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while busy() < 50 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        let own = memory::cpu_millis(child.id()).unwrap();
        assert!(own >= 50, "child used {own} ms");
        assert!(memory::cpu_millis(pid).unwrap() >= own);
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(memory::cpu_millis(child.id()), None);
    }

    #[tokio::test]
    async fn framing_is_bounded_even_without_newlines() {
        let mut bytes = BufReader::new(&b"123456789"[..]);
        assert!(read_line(&mut bytes, 8).await.is_err());
        let mut bytes = BufReader::new(&b"first\nsecond\n"[..]);
        assert_eq!(read_line(&mut bytes, 8).await.unwrap(), b"first\n");
        assert_eq!(read_line(&mut bytes, 8).await.unwrap(), b"second\n");
    }

    #[tokio::test]
    async fn relay_forwards_bound_connections_with_the_run_preamble() {
        let directory = tempfile::tempdir().unwrap();
        let socket = directory.path().join(SOCKET);
        let gateway = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = gateway.local_addr().unwrap().port();
        let relay = Arc::new(Relay::default());
        tokio::spawn(forward(
            UnixListener::bind(&socket).unwrap(),
            relay.clone(),
            ("127.0.0.1".into(), port),
        ));
        let mut unbound = tokio::net::UnixStream::connect(&socket).await.unwrap();
        let mut buffer = [0_u8; 1];
        assert_eq!(unbound.read(&mut buffer).await.unwrap(), 0);
        let token = "a".repeat(64);
        relay.token.set(token.clone()).unwrap();
        let mut client = tokio::net::UnixStream::connect(&socket).await.unwrap();
        client.write_all(b"PING\n").await.unwrap();
        let (accepted, _) = gateway.accept().await.unwrap();
        let mut accepted = BufReader::new(accepted);
        let mut first = String::new();
        accepted.read_line(&mut first).await.unwrap();
        assert_eq!(first, format!("FLOW-RUN {token}\n"));
        let mut second = String::new();
        accepted.read_line(&mut second).await.unwrap();
        assert_eq!(second, "PING\n");
        relay.closed.cancel();
        assert_eq!(client.read(&mut buffer).await.unwrap(), 0);
    }

    fn test_payload() -> serde_json::Value {
        json!({"job_id":"job","run_id":"run","app_id":"app","board_id":"board","node_id":"node","user_id":"user","credentials":{},"executor_jwt":"signed-capability","callback_url":"http://api:8080"})
    }

    fn request(path: &str, token: &str, body: serde_json::Value) -> Request {
        let body = body.to_string();
        Request::builder()
            .method("POST")
            .uri(path)
            .header("X-Slot-Token", token)
            .header("Content-Length", body.len())
            .body(Body::from(body))
            .unwrap()
    }

    fn execution(token: &str, run_id: &str) -> Request {
        let mut payload = test_payload();
        payload["run_id"] = json!(run_id);
        request(
            "/execute",
            token,
            json!({"mode":"callback-queued","payload":payload,"proxy_token":"p".repeat(64)}),
        )
    }

    async fn lines(response: Response) -> Vec<serde_json::Value> {
        let body = to_bytes(response.into_body(), MAX_OUTPUT).await.unwrap();
        std::str::from_utf8(&body)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    #[tokio::test]
    async fn authenticated_transport_delivers_one_child_result_and_exit_acknowledgement() {
        let supervisor = supervisor(1, vec![lane(ANSWER)]);
        let token = supervisor.settings.token.clone();
        let denied = execute(State(supervisor.clone()), execution("wrong", "run")).await;
        assert_eq!(denied.status(), StatusCode::FORBIDDEN);
        assert_eq!(supervisor.lock().admitted, 0);
        let mut payload = test_payload();
        payload["run_id"] = json!("run");
        let unbound = request(
            "/execute",
            &token,
            json!({"mode":"callback-queued","payload":payload,"proxy_token":"short"}),
        );
        let refused = execute(State(supervisor.clone()), unbound).await;
        assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
        let response = execute(State(supervisor.clone()), execution(&token, "run")).await;
        assert_eq!(response.status(), StatusCode::OK);
        let repeated = execute(State(supervisor.clone()), execution(&token, "other")).await;
        assert_eq!(repeated.status(), StatusCode::CONFLICT);
        let lines = lines(response).await;
        assert_eq!(lines[0]["payload"]["answer"], 42);
        assert_eq!(lines[1]["slot_exit_code"], 0);
        tokio::time::timeout(Duration::from_secs(2), supervisor.finished.cancelled())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn disconnected_manager_does_not_leave_the_child_running() {
        let supervisor = supervisor(1, vec![lane(ANSWER)]);
        let token = supervisor.settings.token.clone();
        let response = execute(State(supervisor.clone()), execution(&token, "run")).await;
        drop(response);
        tokio::time::timeout(Duration::from_secs(2), supervisor.finished.cancelled())
            .await
            .unwrap();
        let state = supervisor.lock();
        assert!(state.lanes.is_empty() && state.runs.is_empty());
    }

    #[tokio::test]
    async fn cancelling_one_run_reports_the_stop_and_keeps_the_shared_slot() {
        let supervisor = supervisor(2, vec![lane("cat >/dev/null; sleep 30"), lane(ANSWER)]);
        let token = supervisor.settings.token.clone();
        let long = execute(State(supervisor.clone()), execution(&token, "long")).await;
        assert_eq!(long.status(), StatusCode::OK);
        let short = execute(State(supervisor.clone()), execution(&token, "short")).await;
        assert_eq!(short.status(), StatusCode::OK);
        assert_eq!(
            cancel(
                State(supervisor.clone()),
                request("/cancel", &token, json!({"run_id":"long"}))
            )
            .await,
            StatusCode::NO_CONTENT
        );
        let stopped = tokio::time::timeout(Duration::from_secs(5), lines(long))
            .await
            .unwrap();
        assert_eq!(stopped[0]["slot_stop"]["reason"], "cancelled");
        assert_eq!(stopped[1]["slot_exit_code"], -1);
        let finished = lines(short).await;
        assert_eq!(finished[0]["payload"]["answer"], 42);
        assert!(supervisor.lock().runs.is_empty());
        assert!(!supervisor.finished.is_cancelled());
        assert_eq!(
            cancel(
                State(supervisor.clone()),
                request("/cancel", "wrong", json!({"run_id":"long"}))
            )
            .await,
            StatusCode::FORBIDDEN
        );
    }

    #[tokio::test]
    async fn an_unavailable_lane_releases_the_admission() {
        let supervisor = supervisor(2, Vec::new());
        let token = supervisor.settings.token.clone();
        let response = execute(State(supervisor.clone()), execution(&token, "run")).await;
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(supervisor.lock().runs.is_empty());
    }
}
