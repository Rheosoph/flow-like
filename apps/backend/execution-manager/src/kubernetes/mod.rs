//! Async supervision of gVisor execution slots with external egress enforcement.
//!
//! With `SANDBOX_RUNS_PER_SLOT` = 1 every run gets its own single-use slot. With
//! more, a slot serves concurrent runs of one app, each in its own namespaces;
//! the runner reports each run's memory and CPU time, so a slot lost to the
//! Pod's memory limit names the run that most likely exhausted it, and a slot
//! takes runs while their learned cost fits its CPU and memory budget.
mod cost;
pub mod launch;
mod manifests;
mod nodes;
mod packages;
pub mod slot;
mod transport;

use crate::{
    Backend, CommonConfig, Dispatch, Error, EventSink, MAX_EVENT, MAX_OUTPUT, Mode, Reservation,
    Result,
    config::{at_most, positive, safe_id, secret},
};
use async_trait::async_trait;
use cost::{Cost, CostModel, Usage};
use futures_util::TryStreamExt;
use manifests::*;
use reqwest::{Client, Method};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, VecDeque},
    env,
    sync::{
        Arc, Mutex, MutexGuard, OnceLock, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, BufReader},
    sync::{Mutex as AsyncMutex, Notify, OwnedSemaphorePermit, Semaphore},
    time::Instant,
};
use tokio_util::{io::StreamReader, sync::CancellationToken};
use transport::{ClaimStore, Claims, Kube, KubeApi, TransportError};
use uuid::Uuid;

/// A shared slot's memory beyond its runs: the sandbox kernel, the executor
/// binary's page cache and the supervisor's pressure reserve.
const SHARED_BASE_MB: u64 = 256;
const RUN_CPU_REQUEST_MILLIS: u64 = 50;
const MIB: f64 = 1024.0 * 1024.0;

struct Config {
    common: Arc<CommonConfig>,
    image: String,
    gateway_image: String,
    namespace: String,
    pod_name: String,
    pod_uid: String,
    memory_mb: u64,
    cpus: u64,
    tmp_mb: u64,
    /// Disk a shared slot's supervisor may fill with verified package artifacts.
    package_cache_mb: u64,
    runs_per_slot: usize,
    run_memory_mb: u64,
    shared_memory_mb: Option<u64>,
    runtime_class: String,
    key_id: String,
    /// Share of a shared slot's CPU limit its runs may be expected to use together.
    cpu_target: f64,
    /// Lance's parallel range reads per run of a shared slot; 0 keeps Lance's own.
    lance_io_threads: u64,
    /// Node CPU use above which no new slot is started for waiting runs; 0 turns it off.
    node_pressure: f64,
    node_selector: Value,
    tolerations: Value,
    affinity: Value,
    pull_secrets: Value,
    ca_config_map: Option<String>,
    app_name: String,
    kubernetes_host: String,
    kubernetes_port: u16,
}

impl Config {
    fn from_env(common: Arc<CommonConfig>) -> Result<Self> {
        let value =
            |key: &str| env::var(key).map_err(|_| Error::invalid(format!("{key} is required")));
        let json_env = |key: &str, default: &str| -> Result<Value> {
            serde_json::from_str(&env::var(key).unwrap_or_else(|_| default.into()))
                .map_err(|_| Error::invalid(format!("{key} must contain valid JSON")))
        };
        let result = Self {
            common,
            image: value("SANDBOX_IMAGE")?,
            gateway_image: value("SANDBOX_GATEWAY_IMAGE")?,
            namespace: value("NAMESPACE")?,
            pod_name: value("POD_NAME")?,
            pod_uid: value("POD_UID")?,
            memory_mb: positive("SANDBOX_MEMORY_MB", 1024, 262144)?,
            cpus: positive("SANDBOX_CPUS", 1, 128)?,
            tmp_mb: positive("SANDBOX_TMP_MB", 256, 65536)?,
            package_cache_mb: positive("SANDBOX_PACKAGE_CACHE_MB", 2048, 1_048_576)?,
            runs_per_slot: positive("SANDBOX_RUNS_PER_SLOT", 1, 32)? as usize,
            run_memory_mb: positive("SANDBOX_RUN_MEMORY_MB", 512, 262144)?,
            shared_memory_mb: env::var("SANDBOX_SLOT_MEMORY_MB")
                .is_ok()
                .then(|| positive("SANDBOX_SLOT_MEMORY_MB", 0, 1_048_576))
                .transpose()?,
            runtime_class: env::var("SANDBOX_RUNTIME_CLASS").unwrap_or_else(|_| "runsc".into()),
            key_id: value("BACKEND_KID")?,
            cpu_target: fraction("SANDBOX_CPU_TARGET", 0.85, false)?,
            lance_io_threads: at_most("SANDBOX_LANCE_IO_THREADS", 16, 256)?,
            node_pressure: fraction("NODE_PRESSURE_CPU", 0.85, true)?,
            node_selector: json_env("SANDBOX_NODE_SELECTOR", "{}")?,
            tolerations: json_env("SANDBOX_TOLERATIONS", "[]")?,
            affinity: json_env("SANDBOX_AFFINITY", "{}")?,
            pull_secrets: json_env("SANDBOX_IMAGE_PULL_SECRETS", "[]")?,
            ca_config_map: env::var("SANDBOX_CA_CONFIGMAP")
                .ok()
                .filter(|name| !name.is_empty()),
            app_name: env::var("APP_NAME").unwrap_or_else(|_| "flow-like".into()),
            kubernetes_host: value("KUBERNETES_SERVICE_HOST")?,
            kubernetes_port: positive("KUBERNETES_SERVICE_PORT_HTTPS", 443, 65535)? as u16,
        };
        let digest = regex::Regex::new(r"^[A-Za-z0-9][A-Za-z0-9._:/-]*@sha256:[a-f0-9]{64}$")
            .expect("static image expression");
        let dns = regex::Regex::new(r"^[a-z0-9](?:[a-z0-9.-]{0,61}[a-z0-9])?$")
            .expect("static DNS expression");
        if !digest.is_match(&result.image) || !digest.is_match(&result.gateway_image) {
            return Err(Error::invalid(
                "Sandbox images require immutable sha256 digests",
            ));
        }
        if result
            .ca_config_map
            .as_ref()
            .is_some_and(|name| !dns.is_match(name))
        {
            return Err(Error::invalid(
                "SANDBOX_CA_CONFIGMAP must be a Kubernetes name",
            ));
        }
        if !dns.is_match(&result.common.installation)
            || result.common.warm_pool_size > result.common.capacity
            || result.common.warm_idle_seconds < 60
        {
            return Err(Error::invalid(
                "Invalid installation name, warm reserve or slot age",
            ));
        }
        if result.runtime_class.is_empty()
            || matches!(result.runtime_class.as_str(), "runc" | "default")
        {
            return Err(Error::invalid(
                "A configured gVisor RuntimeClass is required",
            ));
        }
        if !result.node_selector.is_object()
            || !result.tolerations.is_array()
            || !result.affinity.is_object()
            || !result.pull_secrets.is_array()
        {
            return Err(Error::invalid("Invalid sandbox scheduling configuration"));
        }
        if result
            .shared_memory_mb
            .is_some_and(|memory| memory < SHARED_BASE_MB + result.run_memory_mb)
        {
            return Err(Error::invalid(format!(
                "SANDBOX_SLOT_MEMORY_MB must be at least {SHARED_BASE_MB} plus SANDBOX_RUN_MEMORY_MB, so one run can use its whole budget"
            )));
        }
        Ok(result)
    }

    fn execution_budget(&self) -> u64 {
        self.common.timeout + self.common.startup_grace + self.common.terminal_grace
    }
    fn shared(&self) -> bool {
        self.runs_per_slot > 1
    }
    /// A shared slot's Pod limit: the configured one, which may overcommit the run
    /// budgets (the supervisor then stops the largest run under pressure), or
    /// every run's full budget. Runs share the executor binary's file pages.
    fn slot_memory_mb(&self) -> u64 {
        if self.shared() {
            self.shared_memory_mb
                .unwrap_or(SHARED_BASE_MB + self.runs_per_slot as u64 * self.run_memory_mb)
        } else {
            self.memory_mb
        }
    }
    /// What the runs of one shared slot may use together.
    fn slot_budget(&self) -> Cost {
        Cost {
            cpu: self.cpus as f64 * self.cpu_target,
            memory: self.slot_memory_mb().saturating_sub(SHARED_BASE_MB) as f64 * MIB,
        }
    }
    fn cost_model(&self) -> CostModel {
        let budget = self.slot_budget();
        let seats = self.runs_per_slot as f64;
        CostModel::new(
            Cost {
                cpu: budget.cpu / seats,
                memory: budget.memory / seats,
            },
            Cost {
                cpu: self.cpus as f64,
                memory: self.run_memory_mb as f64 * MIB,
            },
        )
    }
    /// Seats a slot offers runs that cost `cost` each.
    fn seats(&self, cost: Cost) -> usize {
        let budget = self.slot_budget();
        let fit = (budget.cpu / cost.cpu).min(budget.memory / cost.memory) + 1e-9;
        (fit.floor() as usize).clamp(1, self.runs_per_slot)
    }
    /// Runs of a shared slot mostly wait on network calls, so the scheduler
    /// reserves a small CPU share per run and the runs share the slot's CPU limit.
    fn runner_cpu_request(&self) -> String {
        format!(
            "{}m",
            (RUN_CPU_REQUEST_MILLIS * self.runs_per_slot as u64).max(100)
        )
    }
    /// A slot takes new runs only while each can still finish within the Pod's lifetime.
    fn accepting(&self, slot: &Slot) -> bool {
        now() - slot.born < (self.common.warm_idle_seconds - 30) as f64
    }
    fn marker_name(&self, run_id: &str) -> String {
        format!(
            "flow-cancel-{:x}",
            Sha256::digest(format!("{}\0{run_id}", self.common.installation).as_bytes())
        )[..60]
            .to_owned()
    }
}

/// A share in (0, 1]; zero only where it turns the check off.
fn fraction(key: &str, default: f64, zero_disables: bool) -> Result<f64> {
    let value = match env::var(key) {
        Ok(raw) => raw
            .trim()
            .parse::<f64>()
            .map_err(|_| Error::invalid(format!("{key} must be a number")))?,
        Err(_) => default,
    };
    if (value > 0.0 || (zero_disables && value == 0.0)) && value <= 1.0 {
        Ok(value)
    } else {
        Err(Error::invalid(format!("{key} must be between 0 and 1")))
    }
}

pub(super) fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}
fn run_hash(run_id: &str) -> String {
    format!("{:x}", Sha256::digest(run_id.as_bytes()))[..48].to_owned()
}
fn endpoint(ip: &str, port: u16) -> String {
    if ip.contains(':') {
        format!("http://[{ip}]:{port}")
    } else {
        format!("http://{ip}:{port}")
    }
}
fn transport_error(_: TransportError) -> Error {
    Error::internal("Kubernetes supervision request failed")
}

async fn send_with_header_deadline(
    request: reqwest::RequestBuilder,
    remaining: Duration,
) -> Result<reqwest::Response> {
    tokio::time::timeout(remaining, request.send())
        .await
        .map_err(|_| Error::internal("Execution admission exceeded its startup budget"))?
        .map_err(|error| slot_transport_error("Execution transport failed", &error))
}

/// Slot requests go to Pod addresses on fixed paths, so the path, status and
/// failure kind are safe to log; the error itself keeps a fixed text.
fn slot_transport_error(context: &'static str, error: &reqwest::Error) -> Error {
    let kind = if error.is_connect() {
        "connect"
    } else if error.is_timeout() {
        "timeout"
    } else {
        "transport"
    };
    let path = error.url().map(reqwest::Url::path).unwrap_or_default();
    tracing::warn!(path, kind, "{context}");
    Error::internal(context)
}

fn slot_refusal(context: &'static str, response: &reqwest::Response) -> Error {
    tracing::warn!(
        path = response.url().path(),
        status = response.status().as_u16(),
        "{context}"
    );
    Error::internal(context)
}

struct Slot {
    name: String,
    runner_token: String,
    gateway_token: String,
    born: f64,
    runner_ip: String,
    gateway_ip: String,
    runner_started: f64,
    gateway_started: f64,
    cleanup: AsyncMutex<bool>,
    tenancy: Mutex<Tenancy>,
    exhausted: OnceLock<Option<Culprit>>,
}

/// The runs a slot serves. Lock order: manager state before tenancy.
#[derive(Default)]
struct Tenancy {
    app: Option<String>,
    runs: HashMap<String, Tenant>,
    admitted: usize,
    closed: bool,
    dead: bool,
    idle_since: f64,
}

#[derive(Default)]
struct Tenant {
    board_id: String,
    memory: u64,
    previous: u64,
    peak: u64,
    predicted: Cost,
    cpu_seconds: f64,
    cpu_at: f64,
    /// Cores used between the last two reports.
    cpu_rate: f64,
}

/// Reports closer together than this say little about a run's rate.
const RATE_WINDOW_SECONDS: f64 = 2.0;

impl Tenant {
    /// What the run holds of its slot: its estimate, or more once it uses more.
    fn load(&self) -> Cost {
        self.predicted.max(Cost {
            cpu: self.cpu_rate,
            memory: self.memory as f64,
        })
    }
}

impl Tenancy {
    fn load(&self) -> Cost {
        self.runs
            .values()
            .fold(Cost::default(), |load, tenant| load.add(tenant.load()))
    }
}

/// The run that most likely exhausted a slot's memory.
struct Culprit {
    run_id: String,
    board_id: String,
    memory: u64,
    runs: usize,
}

impl Slot {
    fn new() -> Self {
        Self {
            name: format!("flow-slot-{}", Uuid::new_v4().simple()),
            runner_token: secret_token(),
            gateway_token: secret_token(),
            born: now(),
            runner_ip: String::new(),
            gateway_ip: String::new(),
            runner_started: 0.0,
            gateway_started: 0.0,
            cleanup: AsyncMutex::new(false),
            tenancy: Mutex::new(Tenancy::default()),
            exhausted: OnceLock::new(),
        }
    }

    fn tenancy(&self) -> MutexGuard<'_, Tenancy> {
        self.tenancy.lock().expect("slot tenancy")
    }

    fn admit(&self, payload: &Dispatch, predicted: Cost) {
        let mut tenancy = self.tenancy();
        tenancy.app = Some(payload.app_id.clone());
        tenancy.admitted += 1;
        tenancy.runs.insert(
            payload.run_id.clone(),
            Tenant {
                board_id: payload.board_id.clone(),
                predicted,
                ..Tenant::default()
            },
        );
    }

    fn observe(&self, run_id: &str, memory: Option<u64>, peak: Option<u64>, cpu: Option<f64>) {
        if let Some(tenant) = self.tenancy().runs.get_mut(run_id) {
            if let Some(memory) = memory {
                tenant.previous = if tenant.memory == 0 {
                    memory
                } else {
                    tenant.memory
                };
                tenant.memory = memory;
            }
            tenant.peak = tenant.peak.max(tenant.memory).max(peak.unwrap_or(0));
            if let Some(cpu) = cpu.filter(|cpu| cpu.is_finite()) {
                let at = now();
                if tenant.cpu_at == 0.0 {
                    (tenant.cpu_seconds, tenant.cpu_at) = (cpu, at);
                } else if at - tenant.cpu_at >= RATE_WINDOW_SECONDS {
                    tenant.cpu_rate = ((cpu - tenant.cpu_seconds) / (at - tenant.cpu_at)).max(0.0);
                    (tenant.cpu_seconds, tenant.cpu_at) = (cpu, at);
                }
            }
        }
    }

    /// Fixed at the first confirmed memory exhaustion, so every run that the
    /// slot took down names the same culprit. A run that was still growing at
    /// its last sample counts its growth once more.
    fn culprit(&self, found: impl FnOnce(&Option<Culprit>)) -> &Option<Culprit> {
        let mut first = false;
        let culprit = self.exhausted.get_or_init(|| {
            first = true;
            let tenancy = self.tenancy();
            tenancy
                .runs
                .iter()
                .max_by_key(|(_, tenant)| {
                    tenant.memory + tenant.memory.saturating_sub(tenant.previous)
                })
                .map(|(run_id, tenant)| Culprit {
                    run_id: run_id.clone(),
                    board_id: tenant.board_id.clone(),
                    memory: tenant.memory,
                    runs: tenancy.runs.len(),
                })
        });
        if first {
            found(culprit);
        }
        culprit
    }
}

fn secret_token() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

fn mib(bytes: u64) -> u64 {
    bytes.div_ceil(1024 * 1024)
}

fn other_runs(count: usize) -> String {
    match count {
        1 => "1 other run".into(),
        count => format!("{count} other runs"),
    }
}

/// Why the runner's container ended, once the kubelet reports it.
fn termination_reason(pod: &Value) -> Option<String> {
    let container = &pod["status"]["containerStatuses"][0];
    container["state"]["terminated"]["reason"]
        .as_str()
        .or_else(|| container["lastState"]["terminated"]["reason"].as_str())
        .or_else(|| terminal(pod).then(|| pod["status"]["reason"].as_str().unwrap_or("Failed")))
        .filter(|reason| reason.len() <= 64 && reason.bytes().all(|b| b.is_ascii_alphanumeric()))
        .map(str::to_owned)
}

#[derive(Default)]
struct Outcome {
    completed: Option<Value>,
    exit: Option<i64>,
    stop: Option<Value>,
    usage: Option<Usage>,
}

const LINGER_SECONDS: f64 = 60.0;
const SANDBOX_STATUS_WAIT: Duration = Duration::from_secs(10);
/// Slots created at once for waiting runs, beyond the warm reserve's own rate.
const DEMAND_CREATIONS: usize = 32;

#[derive(Default)]
struct State {
    warm: VecDeque<Arc<Slot>>,
    active: HashMap<String, Arc<Slot>>,
    creating: usize,
    reserving: usize,
    retiring: usize,
    /// Runs waiting for a slot, by app.
    waiting: HashMap<String, usize>,
    warm_failures: u64,
    assignment_seconds: f64,
    assignments: u64,
    memory_stops: u64,
    sandbox_exhausted: u64,
}

impl State {
    fn waiting_runs(&self) -> usize {
        self.waiting.values().sum()
    }

    /// Slots that seat every waiting run: a slot takes runs of one app only.
    fn demanded_slots(&self, seats: impl Fn(&str) -> usize) -> usize {
        self.waiting
            .iter()
            .map(|(app, runs)| runs.div_ceil(seats(app).max(1)))
            .sum()
    }

    fn stop_waiting(&mut self, app: &str) {
        if let Some(runs) = self.waiting.get_mut(app) {
            *runs -= 1;
            if *runs == 0 {
                self.waiting.remove(app);
            }
        }
    }
}

struct Manager {
    config: Config,
    kube: Arc<dyn KubeApi>,
    claims: Arc<dyn ClaimStore>,
    client: Client,
    state: Mutex<State>,
    capacity: Arc<Semaphore>,
    ready: AtomicBool,
    stopping: CancellationToken,
    changed: Notify,
    /// Woken when a slot or a place in a shared slot becomes free.
    available: Notify,
    owner: Weak<Self>,
    costs: Mutex<CostModel>,
    nodes: Mutex<nodes::Placement>,
}

/// Counts a run waiting for a slot as demand; the drop covers a cancelled wait.
struct Waiting<'a>(&'a Manager, &'a str);

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.0
            .state
            .lock()
            .expect("manager state")
            .stop_waiting(self.1);
    }
}

pub async fn from_env(common: Arc<CommonConfig>) -> Result<Arc<dyn Backend>> {
    let config = Config::from_env(common)?;
    let kube = Arc::new(
        Kube::new(
            &config.namespace,
            &config.kubernetes_host,
            config.kubernetes_port,
        )
        .await
        .map_err(transport_error)?,
    );
    let claims = Claims::new(
        &secret("REDIS_URL")?,
        &config.namespace,
        &config.common.installation,
        86400 + config.common.budget() + 120,
    )
    .map_err(|_| {
        Error::invalid(
            "REDIS_URL must be authenticated redis:// or rediss:// without query overrides",
        )
    })?;
    Ok(Manager::new(config, kube, claims)?)
}

impl Manager {
    fn new(
        config: Config,
        kube: Arc<dyn KubeApi>,
        claims: Arc<dyn ClaimStore>,
    ) -> Result<Arc<Self>> {
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .pool_idle_timeout(Duration::from_secs(30))
            .pool_max_idle_per_host(2)
            .connect_timeout(Duration::from_secs(5))
            .build()?;
        Ok(Arc::new_cyclic(|owner| Self {
            capacity: Arc::new(Semaphore::new(config.common.capacity)),
            costs: Mutex::new(config.cost_model()),
            nodes: Mutex::new(nodes::Placement::default()),
            config,
            kube,
            claims,
            client,
            state: Mutex::new(State::default()),
            ready: AtomicBool::new(false),
            stopping: CancellationToken::new(),
            changed: Notify::new(),
            available: Notify::new(),
            owner: owner.clone(),
        }))
    }

    fn fail_closed(&self) {
        self.ready.store(false, Ordering::Release);
        self.stopping.cancel();
        self.changed.notify_waiters();
        self.available.notify_waiters();
    }

    /// The Pod's address and start time once it is ready, or with `address_only`
    /// as soon as its sandbox has an address.
    async fn wait_ready(&self, name: &str, address_only: bool) -> Result<(String, f64)> {
        let until = Instant::now() + Duration::from_secs(180);
        loop {
            if self.stopping.is_cancelled() || Instant::now() >= until {
                return Err(Error::internal("Warm Pod did not become ready"));
            }
            if let Some(pod) = self.kube.get("pods", name).await.map_err(transport_error)? {
                if matches!(
                    pod["status"]["phase"].as_str(),
                    Some("Failed" | "Succeeded")
                ) {
                    return Err(Error::internal("Warm Pod exited before assignment"));
                }
                let ready = pod["status"]["conditions"].as_array().is_some_and(|items| {
                    items
                        .iter()
                        .any(|item| item["type"] == "Ready" && item["status"] == "True")
                });
                let addressed = pod["status"]["podIP"]
                    .as_str()
                    .is_some_and(|ip| !ip.is_empty());
                if ready || (address_only && addressed) {
                    let ip = pod["status"]["podIP"]
                        .as_str()
                        .ok_or_else(|| Error::internal("Warm Pod has no address"))?;
                    let started = pod_start(&pod)
                        .ok_or_else(|| Error::internal("Warm Pod has no start time"))?;
                    return Ok((ip.into(), started));
                }
            }
            tokio::select! { _ = self.stopping.cancelled()=>return Err(Error::Unavailable), _ = tokio::time::sleep(Duration::from_millis(250))=>{} }
        }
    }

    async fn create_slot(&self) -> Result<Arc<Slot>> {
        let mut slot = Slot::new();
        let result = async {
            // Both restrictive policies exist before either Pod can be scheduled.
            for gateway in [false, true] {
                self.kube
                    .request(
                        Method::POST,
                        "networkpolicies",
                        None,
                        Some(self.config.policy(&slot, gateway)),
                        &[],
                    )
                    .await
                    .map_err(transport_error)?;
            }
            self.kube
                .request(
                    Method::POST,
                    "pods",
                    None,
                    Some(self.config.pod(&slot, true)),
                    &[],
                )
                .await
                .map_err(transport_error)?;
            // The runner only needs the gateway's address; both Pods then start together.
            let gateway = format!("{}-gateway", slot.name);
            (slot.gateway_ip, slot.gateway_started) = self.wait_ready(&gateway, true).await?;
            let mut runner = self.config.pod(&slot, false);
            nodes::prefer(&mut runner, &self.placement().1);
            self.kube
                .request(Method::POST, "pods", None, Some(runner), &[])
                .await
                .map_err(transport_error)?;
            let runner = format!("{}-runner", slot.name);
            let (gateway, runner) = tokio::join!(
                self.wait_ready(&gateway, false),
                self.wait_ready(&runner, false)
            );
            gateway?;
            (slot.runner_ip, slot.runner_started) = runner?;
            Ok(())
        }
        .await;
        if let Err(error) = result {
            self.discard(&slot).await?;
            return Err(error);
        }
        Ok(Arc::new(slot))
    }

    async fn refill(self: Arc<Self>) {
        while !self.stopping.is_cancelled() {
            let needed = {
                let mut state = self.state.lock().expect("manager state");
                let common = &self.config.common;
                // Busy nodes take no slots beyond the warm reserve: waiting runs
                // wait for a seat instead of slowing every run on the node.
                let demand = if self.placement().0 {
                    0
                } else {
                    self.demanded_slots(&state)
                };
                let creators = common
                    .warm_create_concurrency
                    .max(demand.min(DEMAND_CREATIONS));
                if state.warm.len() + state.creating + state.retiring + state.reserving
                    < common.warm_pool_size + demand
                    && state.creating < creators
                {
                    state.creating += 1;
                    true
                } else {
                    false
                }
            };
            if needed {
                let manager = self.clone();
                tokio::spawn(async move {
                    match manager.create_slot().await {
                        Ok(slot) => {
                            let retire = {
                                let mut state = manager.state.lock().expect("manager state");
                                if manager.stopping.is_cancelled() {
                                    true
                                } else {
                                    state.warm.push_back(slot.clone());
                                    false
                                }
                            };
                            if retire {
                                let _ = manager.discard(&slot).await;
                            }
                        }
                        Err(_) => {
                            manager.state.lock().expect("manager state").warm_failures += 1;
                            tracing::warn!(
                                "Warm slot initialization failed; inspect execution Pod events"
                            );
                            tokio::time::sleep(Duration::from_secs(2)).await;
                        }
                    }
                    manager.state.lock().expect("manager state").creating -= 1;
                    manager.changed.notify_one();
                    manager.available.notify_waiters();
                });
                continue;
            }
            tokio::select! {_ = self.stopping.cancelled()=>break,_ = self.changed.notified()=>{},_ = tokio::time::sleep(Duration::from_secs(1))=>{}}
        }
    }

    async fn sweep(self: Arc<Self>) {
        loop {
            tokio::select! {_ = self.stopping.cancelled()=>return,_ = tokio::time::sleep(Duration::from_secs(5))=>{}}
            if self.sweep_once().await.is_err() {
                self.fail_closed();
                return;
            }
        }
    }

    async fn sweep_once(&self) -> Result<()> {
        self.claims
            .ping()
            .await
            .map_err(|_| Error::internal("Execution assignment registry unavailable"))?;
        let expired = {
            let mut state = self.state.lock().expect("manager state");
            let mut expired = Vec::new();
            // Slots started for a burst beyond the reserve leave once unused for a while.
            let mut surplus = state
                .warm
                .len()
                .saturating_sub(self.config.common.warm_pool_size);
            state.warm.retain(|slot| {
                let spare = surplus > 0 && now() - slot.born >= LINGER_SECONDS;
                if self.config.accepting(slot) && !spare {
                    true
                } else {
                    surplus = surplus.saturating_sub(1);
                    expired.push(slot.clone());
                    false
                }
            });
            state.retiring += expired.len();
            expired
        };
        for slot in expired {
            let result = self.discard(&slot).await;
            self.state.lock().expect("manager state").retiring -= 1;
            self.changed.notify_one();
            result?;
        }
        for slot in self.idle_shared_slots() {
            self.discard(&slot).await?;
        }
        let selector = format!("{INSTALLATION}={}", self.config.common.installation);
        for pod in self
            .kube
            .list("pods", &format!("{selector},{MANAGER}"))
            .await
            .map_err(transport_error)?
        {
            if expired_object(&pod) {
                self.finish_pod(
                    pod,
                    Instant::now() + Duration::from_secs(self.config.common.cleanup_timeout),
                )
                .await?;
            }
        }
        for marker in self
            .kube
            .list(
                "configmaps",
                &format!("{selector},{COMPONENT}=execution-cancellation"),
            )
            .await
            .map_err(transport_error)?
        {
            if expired_object(&marker) {
                self.kube
                    .delete("configmaps", &marker)
                    .await
                    .map_err(transport_error)?;
            }
        }
        Ok(())
    }

    /// Shared slots past their lingering time, or that can no longer take runs,
    /// are closed here, under the state lock, so no reservation can pick them.
    fn idle_shared_slots(&self) -> Vec<Arc<Slot>> {
        let state = self.state.lock().expect("manager state");
        state
            .active
            .values()
            .filter(|slot| {
                let mut tenancy = slot.tenancy();
                let idle = tenancy.app.is_some()
                    && tenancy.runs.is_empty()
                    && (tenancy.closed
                        || self.stopping.is_cancelled()
                        || !self.config.accepting(slot)
                        || now() - tenancy.idle_since >= LINGER_SECONDS);
                if idle {
                    tenancy.closed = true;
                }
                idle
            })
            .cloned()
            .collect()
    }

    fn estimate(&self, payload: &Dispatch) -> Cost {
        self.costs.lock().expect("cost model").estimate(
            &payload.app_id,
            &payload.board_id,
            &payload.node_id,
        )
    }

    fn demanded_slots(&self, state: &State) -> usize {
        let costs = self.costs.lock().expect("cost model");
        state.demanded_slots(|app| self.config.seats(costs.app_estimate(app)))
    }

    /// Whether every execution node is busy, and the nodes new slots should prefer.
    fn placement(&self) -> (bool, Vec<(String, u32)>) {
        let nodes = self.nodes.lock().expect("node placement");
        if nodes.current() {
            (nodes.pressure, nodes.cool.clone())
        } else {
            (false, Vec::new())
        }
    }

    async fn watch_nodes(self: Arc<Self>) {
        let selector = nodes::label_selector(&self.config.node_selector);
        loop {
            let assessed = async {
                let nodes = self.kube.list("nodes", &selector).await?;
                let usage = self.kube.list("nodes.metrics", "").await?;
                Ok::<_, TransportError>(nodes::assess(
                    &nodes,
                    &usage,
                    &self.config.tolerations,
                    self.config.node_pressure,
                ))
            }
            .await;
            match assessed {
                Ok(Some(placement)) => {
                    *self.nodes.lock().expect("node placement") = placement;
                    self.changed.notify_one();
                }
                Ok(None) => {}
                Err(TransportError::Status(status @ (401 | 403 | 404))) => {
                    tracing::warn!(
                        status,
                        "Node metrics are unavailable; slots start without regard to node CPU use"
                    );
                    return;
                }
                Err(_) => {}
            }
            tokio::select! {
                _ = self.stopping.cancelled() => return,
                _ = tokio::time::sleep(nodes::INTERVAL) => {}
            }
        }
    }

    /// A slot for this run, waiting until `deadline` for one to become free.
    /// Waiting runs count as demand, so `refill` starts slots beyond the warm reserve.
    async fn assign(&self, payload: &Dispatch, deadline: Instant) -> Result<(Arc<Slot>, bool)> {
        let cost = self.estimate(payload);
        let mut waiting = None;
        loop {
            let available = self.available.notified();
            tokio::pin!(available);
            available.as_mut().enable();
            {
                let mut state = self.state.lock().expect("manager state");
                // A replay must not touch the tenancy of the reservation it repeats.
                let outcome = if state
                    .active
                    .values()
                    .any(|slot| slot.tenancy().runs.contains_key(&payload.run_id))
                {
                    Some(Err(Error::Cancelled))
                } else if let Some((slot, fresh)) = self.take(&mut state, payload, cost) {
                    slot.admit(payload, cost);
                    Some(Ok((slot, fresh)))
                } else if Instant::now() >= deadline || !self.ready() {
                    Some(Err(Error::NoCapacity))
                } else {
                    None
                };
                if let Some(outcome) = outcome {
                    // Settled under the same lock, so refill never counts this run twice.
                    if waiting.take().map(std::mem::forget).is_some() {
                        state.stop_waiting(&payload.app_id);
                    }
                    return outcome;
                }
                if waiting.is_none() {
                    *state.waiting.entry(payload.app_id.clone()).or_default() += 1;
                    waiting = Some(Waiting(self, &payload.app_id));
                    self.changed.notify_one();
                }
            }
            tokio::select! {
                _ = available => {}
                _ = tokio::time::sleep_until(deadline) => {}
                _ = self.stopping.cancelled() => {}
            }
        }
    }

    fn take(&self, state: &mut State, payload: &Dispatch, cost: Cost) -> Option<(Arc<Slot>, bool)> {
        if let Some(slot) = self
            .config
            .shared()
            .then(|| self.pack(state, payload, cost))
            .flatten()
        {
            return Some((slot, false));
        }
        let index = state
            .warm
            .iter()
            .position(|slot| self.config.accepting(slot))?;
        let slot = state.warm.remove(index).expect("selected warm slot");
        state.reserving += 1;
        state.active.insert(slot.name.clone(), slot.clone());
        Some((slot, true))
    }

    /// The busiest open slot of this app that the run still fits, so runs
    /// consolidate into fewer Pods without crowding a slot's CPU or memory.
    fn pack(&self, state: &State, payload: &Dispatch, cost: Cost) -> Option<Arc<Slot>> {
        let budget = self.config.slot_budget();
        state
            .active
            .values()
            .filter(|slot| self.config.accepting(slot))
            .filter_map(|slot| {
                let tenancy = slot.tenancy();
                let load = tenancy.load();
                (!tenancy.closed
                    && tenancy.app.as_deref() == Some(payload.app_id.as_str())
                    && tenancy.runs.len() < self.config.runs_per_slot
                    && (tenancy.runs.is_empty() || load.fits(cost, budget)))
                .then(|| (load.cpu, slot.clone()))
            })
            .max_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, slot)| slot)
    }

    async fn control(
        &self,
        address: String,
        header: &str,
        token: &str,
        body: Option<Value>,
    ) -> Result<()> {
        let mut request = self
            .client
            .post(address)
            .header(header, token)
            .timeout(Duration::from_secs(10));
        if let Some(body) = body {
            request = request.json(&body);
        } else {
            request = request.body("");
        }
        let response = request
            .send()
            .await
            .map_err(|error| slot_transport_error("Execution slot control unavailable", &error))?;
        if !matches!(response.status().as_u16(), 200 | 204) {
            return Err(slot_refusal(
                "Execution slot refused a control request",
                &response,
            ));
        }
        Ok(())
    }

    async fn request_gateway(&self, slot: &Slot, path: &str, body: Option<Value>) -> Result<()> {
        self.control(
            format!("{}{path}", endpoint(&slot.gateway_ip, 9001)),
            "X-Gateway-Token",
            &slot.gateway_token,
            body,
        )
        .await
    }

    async fn request_runner(&self, slot: &Slot, path: &str, body: Value) -> Result<()> {
        self.control(
            format!("{}{path}", endpoint(&slot.runner_ip, 8080)),
            "X-Slot-Token",
            &slot.runner_token,
            Some(body),
        )
        .await
    }

    /// Ends one run inside a shared slot that another replica may own, with the
    /// tokens from the Pod's own specification.
    async fn release_shared(&self, pod: &Value, run_id: &str) -> Result<()> {
        let ip = pod["status"]["podIP"]
            .as_str()
            .ok_or_else(|| Error::internal("Shared slot Pod has no address"))?;
        let variable = |name: &str| {
            pod["spec"]["containers"][0]["env"]
                .as_array()
                .and_then(|env| env.iter().find(|item| item["name"] == name))
                .and_then(|item| item["value"].as_str())
                .map(str::to_owned)
                .ok_or_else(|| Error::internal("Shared slot Pod has no control token"))
        };
        let (port, path, header, token) = match pod["metadata"]["labels"][COMPONENT].as_str() {
            Some("execution-sandbox") => (8080, "/cancel", "X-Slot-Token", variable("SLOT_TOKEN")?),
            Some("execution-egress") => (
                9001,
                "/release",
                "X-Gateway-Token",
                variable("GATEWAY_TOKEN")?,
            ),
            _ => return Err(Error::internal("Unknown shared slot component")),
        };
        self.control(
            format!("{}{path}", endpoint(ip, port)),
            header,
            &token,
            Some(json!({ "run_id": run_id })),
        )
        .await
    }

    /// Ends one run's tenancy. A single-run slot is discarded as before; a
    /// shared slot cancels the run if it may still be running, withdraws its
    /// egress and keeps serving its other runs.
    async fn leave(&self, slot: &Slot, run_id: &str, abandoned: bool) -> Result<()> {
        if !self.config.shared() {
            return self.discard(slot).await;
        }
        if !slot.tenancy().dead {
            let released = async {
                if abandoned {
                    self.request_runner(slot, "/cancel", json!({ "run_id": run_id }))
                        .await?;
                }
                self.request_gateway(slot, "/release", Some(json!({ "run_id": run_id })))
                    .await
            }
            .await;
            if released.is_err() {
                tracing::warn!(
                    run_id = crate::diagnostic_run_id(run_id),
                    slot = %slot.name,
                    "Shared slot could not release a run; retiring the slot"
                );
                slot.tenancy().closed = true;
            }
        }
        let retire = {
            let _state = self.state.lock().expect("manager state");
            let mut tenancy = slot.tenancy();
            if let Some(tenant) = tenancy.runs.remove(run_id) {
                tracing::info!(
                    run_id = crate::diagnostic_run_id(run_id),
                    slot = %slot.name,
                    memory_peak_bytes = tenant.peak,
                    "Run left its shared slot"
                );
            }
            tenancy.idle_since = now();
            let retire = tenancy.dead
                || (tenancy.runs.is_empty()
                    && (tenancy.closed
                        || self.stopping.is_cancelled()
                        || !self.config.accepting(slot)));
            if retire {
                tenancy.closed = true;
            }
            retire
        };
        if retire {
            self.discard(slot).await
        } else {
            self.available.notify_waiters();
            Ok(())
        }
    }

    fn stop_error(&self, stop: &Value) -> Error {
        let bytes = |key: &str| mib(stop[key].as_u64().unwrap_or(0));
        let reason = stop["reason"].as_str().unwrap_or_default();
        if reason.starts_with("memory_") {
            self.state.lock().expect("manager state").memory_stops += 1;
        }
        match reason {
            "cancelled" => Error::Cancelled,
            "timeout" => Error::internal("Execution exceeded its time budget"),
            "memory_budget" => Error::Stopped(format!(
                "Stopped this run: it used {} MiB of memory, above the {} MiB each run may use in a shared execution sandbox.",
                bytes("memory_bytes"),
                bytes("limit_bytes")
            )),
            "memory_pressure" => Error::Stopped(format!(
                "Stopped this run to protect {}: their shared execution sandbox was nearly out of memory and this run used the most ({} MiB).",
                other_runs(stop["neighbours"].as_u64().unwrap_or(0) as usize),
                bytes("memory_bytes")
            )),
            _ => Error::internal("Execution slot stopped the run"),
        }
    }

    /// After a broken stream, waits briefly for the kubelet to report why the
    /// runner ended. Memory exhaustion names the run that most likely caused it.
    async fn sandbox_failure(&self, slot: &Slot, run_id: &str) -> Option<Error> {
        let name = format!("{}-runner", slot.name);
        let until = Instant::now() + SANDBOX_STATUS_WAIT;
        let reason = loop {
            if let Ok(Some(pod)) = self.kube.get("pods", &name).await
                && let Some(reason) = termination_reason(&pod)
            {
                break reason;
            }
            if Instant::now() >= until || self.stopping.is_cancelled() {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        };
        {
            let mut tenancy = slot.tenancy();
            tenancy.dead = true;
            tenancy.closed = true;
        }
        if reason != "OOMKilled" {
            tracing::error!(
                run_id = crate::diagnostic_run_id(run_id),
                slot = %slot.name,
                reason,
                "Execution sandbox terminated during a run"
            );
            return Some(Error::Stopped(format!(
                "The execution sandbox stopped unexpectedly ({reason})."
            )));
        }
        let culprit = slot.culprit(|culprit| {
            self.state.lock().expect("manager state").sandbox_exhausted += 1;
            tracing::error!(
                slot = %slot.name,
                limit_mb = self.config.slot_memory_mb(),
                culprit_run_id = culprit.as_ref().map(|c| crate::diagnostic_run_id(&c.run_id)),
                culprit_board_id = culprit.as_ref().map(|c| crate::diagnostic_run_id(&c.board_id)),
                culprit_memory_bytes = culprit.as_ref().map(|c| c.memory),
                runs = culprit.as_ref().map(|c| c.runs),
                "Execution sandbox ran out of memory"
            );
        });
        Some(Error::Stopped(self.exhaustion_message(culprit, run_id)))
    }

    fn exhaustion_message(&self, culprit: &Option<Culprit>, run_id: &str) -> String {
        let limit = self.config.slot_memory_mb();
        match culprit {
            None => format!("The execution sandbox ran out of its {limit} MiB of memory."),
            Some(culprit) if culprit.runs <= 1 => format!(
                "This run ran out of memory: its execution sandbox allows {limit} MiB ({} MiB at the last sample).",
                mib(culprit.memory)
            ),
            Some(culprit) if culprit.run_id == run_id => format!(
                "This run most likely exhausted its shared execution sandbox ({limit} MiB): it used the most memory ({} MiB at the last sample), and {} stopped with it.",
                mib(culprit.memory),
                other_runs(culprit.runs - 1)
            ),
            Some(culprit) => format!(
                "Stopped because run {} (board {}) most likely exhausted the shared execution sandbox ({limit} MiB): it used the most memory ({} MiB at the last sample).",
                culprit.run_id,
                culprit.board_id,
                mib(culprit.memory)
            ),
        }
    }

    async fn cancelled(&self, run_id: &str) -> Result<bool> {
        Ok(self
            .kube
            .get("configmaps", &self.config.marker_name(run_id))
            .await
            .map_err(transport_error)?
            .is_some())
    }

    async fn execute_slot(
        &self,
        slot: &Slot,
        payload: Dispatch,
        mode: Mode,
        events: EventSink,
    ) -> Result<Value> {
        let started = Instant::now();
        let admitted = now();
        let deadline = admitted + self.config.execution_budget() as f64;
        let common = &self.config.common;
        let run_id = payload.run_id.clone();
        let proxy_token = secret_token();
        let admission = async {
        tokio::time::timeout(Duration::from_secs(common.startup_grace),async {
            // A shared slot outlives its runs and carries no per-run binding:
            // cancellation finds it through the run's claim.
            if !self.config.shared() {
                let gateway_name=format!("{}-gateway",slot.name);
                let runner_name=format!("{}-runner",slot.name);
                // The two Pod bindings are independent. Wait for both replies even
                // when one fails, then clean up on any failure.
                let (gateway,runner)=tokio::join!(
                    self.kube.request(Method::PATCH,"pods",Some(&gateway_name),Some(self.config.bind(&run_id, deadline, slot.gateway_started)),&[]),
                    self.kube.request(Method::PATCH,"pods",Some(&runner_name),Some(self.config.bind(&run_id, deadline, slot.runner_started)),&[]),
                );
                gateway.map_err(transport_error)?;
                runner.map_err(transport_error)?;
                if self.cancelled(&run_id).await? { return Err(Error::Cancelled); }
            }
            let policy = json!({"callback_url":common.callback_url,"object_store_url":common.object_store_url,
                "app_id":payload.app_id,"run_id":payload.run_id,"executor_jwt":payload.executor_jwt,"deadline":deadline,
                "buckets":common.buckets,"allowed_https_hosts":common.allowed_https_hosts,"object_store_tls_gateway":common.object_store_tls_gateway,
                "channel_nats_url": payload.channel.as_ref().and_then(|grant| match &grant.executor {
                    flow_like_types_contracts::channel::ChannelExecutorGrant::Nats { .. } => common.channel_nats_url.as_ref(),
                    _ => None,
                })});
            self.request_gateway(slot,"/configure",Some(json!({"policy":policy,"proxy_token":proxy_token}))).await?;
            if self.cancelled(&run_id).await? { return Err(Error::Cancelled); }
            Ok(())
        }).await.map_err(|_|Error::internal("Execution admission exceeded its startup budget"))??;
            let request = self
                .client
                .post(format!("{}/execute", endpoint(&slot.runner_ip, 8080)))
                .header("X-Slot-Token", &slot.runner_token)
                .timeout(Duration::from_secs(self.config.execution_budget()))
                .json(&json!({"mode":mode,"payload":payload,"proxy_token":proxy_token}));
            let remaining = Duration::from_secs(common.startup_grace)
                .checked_sub(started.elapsed())
                .ok_or_else(|| Error::internal("Execution admission exceeded its startup budget"))?;
            // Bound admission through the slot's HTTP acknowledgement. The request
            // itself retains the execution budget while its NDJSON body is read.
            let response = send_with_header_deadline(request, remaining).await?;
            if response.status() != reqwest::StatusCode::OK {
                return Err(slot_refusal("Execution slot refused dispatch", &response));
            }
            Ok(response)
        }
        .await;
        // A shared slot that failed one admission would fail every run packed into it next.
        if let Err(error) = &admission
            && self.config.shared()
            && !matches!(error, Error::Cancelled)
        {
            slot.tenancy().closed = true;
        }
        let response = admission?;
        {
            let mut state = self.state.lock().expect("manager state");
            state.assignment_seconds += now() - admitted;
            state.assignments += 1;
        }
        let mut outcome = Outcome::default();
        let read = self
            .read_events(slot, &run_id, response, &events, &mut outcome)
            .await;
        if let Some(usage) = &outcome.usage {
            self.costs.lock().expect("cost model").record(
                &payload.app_id,
                &payload.board_id,
                &payload.node_id,
                usage,
            );
        }
        if let Some(stop) = &outcome.stop {
            return Err(self.stop_error(stop));
        }
        if read.is_ok()
            && outcome.exit == Some(0)
            && let Some(value) = outcome.completed.filter(Value::is_object)
        {
            return Ok(value);
        }
        if outcome.exit.is_none()
            && let Some(error) = self.sandbox_failure(slot, &run_id).await
        {
            return Err(error);
        }
        read?;
        Err(Error::internal(
            "Execution ended without terminal acknowledgement",
        ))
    }

    async fn read_events(
        &self,
        slot: &Slot,
        run_id: &str,
        response: reqwest::Response,
        events: &EventSink,
        outcome: &mut Outcome,
    ) -> Result<()> {
        let stream = response.bytes_stream().map_err(std::io::Error::other);
        let mut reader = BufReader::new(StreamReader::new(stream));
        let mut total = 0usize;
        let mut heartbeat = tokio::time::interval(Duration::from_secs(10));
        heartbeat.tick().await;
        loop {
            // Keep one read future alive across heartbeat ticks: cancelling a
            // partially consumed line would corrupt NDJSON framing.
            let line = read_line(&mut reader, MAX_EVENT);
            tokio::pin!(line);
            let raw = loop {
                tokio::select! {
                    result=&mut line=>break result?,
                    _=heartbeat.tick()=>events.send(json!({"event_id":Uuid::new_v4().simple().to_string(),"timestamp":{"secs_since_epoch":now() as u64,"nanos_since_epoch":0},"event_type":"heartbeat","payload":{}})).await,
                }
            };
            if raw.is_empty() {
                return Ok(());
            }
            total += raw.len();
            if total > MAX_OUTPUT {
                return Err(Error::internal("Execution exceeded its output budget"));
            }
            let event: Value = serde_json::from_slice(&raw)
                .map_err(|_| Error::internal("Execution emitted invalid NDJSON"))?;
            if !event.is_object() {
                return Err(Error::internal("Execution emitted invalid event"));
            }
            if let Some(exit) = event.get("slot_exit_code") {
                outcome.exit = Some(exit.as_i64().unwrap_or(-1));
                continue;
            }
            if let Some(stop) = event.get("slot_stop") {
                outcome.stop = Some(stop.clone());
                continue;
            }
            if event.get("slot_memory_bytes").is_some() {
                let cpu = event["slot_cpu_seconds"].as_f64();
                slot.observe(
                    run_id,
                    event["slot_memory_bytes"].as_u64(),
                    event["slot_memory_peak_bytes"].as_u64(),
                    cpu,
                );
                // Older runners report memory only; their runs teach the model nothing.
                if let (Some(cpu_seconds), Some(wall_seconds)) =
                    (cpu, event["slot_run_seconds"].as_f64())
                {
                    outcome.usage = Some(Usage {
                        cpu_seconds,
                        wall_seconds,
                        peak_bytes: event["slot_memory_peak_bytes"].as_u64().unwrap_or(0),
                    });
                }
                continue;
            }
            if event["event_type"] == "completed" {
                outcome.completed = event.get("payload").cloned();
            }
            events.send(event).await;
        }
    }

    async fn finish_pod(&self, mut pod: Value, until: Instant) -> Result<()> {
        if !terminal(&pod) {
            let name = pod["metadata"]["name"]
                .as_str()
                .ok_or_else(|| Error::internal("Pod identity missing"))?
                .to_owned();
            if let Some(started) = pod_start(&pod) {
                let requested = ((now() - started).max(0.0) as u64) + 1;
                let deadline = pod["spec"]["activeDeadlineSeconds"]
                    .as_u64()
                    .unwrap_or(requested)
                    .min(requested);
                match self
                    .kube
                    .request(
                        Method::PATCH,
                        "pods",
                        Some(&name),
                        Some(json!({"spec":{"activeDeadlineSeconds":deadline}})),
                        &[],
                    )
                    .await
                {
                    Err(TransportError::Status(404)) => return Ok(()),
                    Err(error) => return Err(transport_error(error)),
                    Ok(_) => {}
                }
            } else {
                self.kube
                    .delete("pods", &pod)
                    .await
                    .map_err(transport_error)?;
            }
            loop {
                if Instant::now() >= until {
                    return Err(Error::internal(
                        "Kubelet has not confirmed sandbox termination",
                    ));
                }
                match self
                    .kube
                    .get("pods", &name)
                    .await
                    .map_err(transport_error)?
                {
                    None => return Ok(()),
                    Some(current) if terminal(&current) => {
                        pod = current;
                        break;
                    }
                    Some(_) => {}
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
        self.kube
            .delete("pods", &pod)
            .await
            .map_err(transport_error)
    }

    async fn discard(&self, slot: &Slot) -> Result<()> {
        let mut discarded = slot.cleanup.lock().await;
        if *discarded {
            return Ok(());
        }
        let result = tokio::time::timeout(
            Duration::from_secs(self.config.common.cleanup_timeout),
            async {
                let until =
                    Instant::now() + Duration::from_secs(self.config.common.cleanup_timeout);
                // Preserve restrictive policies until the runner's termination is confirmed.
                for suffix in ["-runner", "-gateway"] {
                    if let Some(pod) = self
                        .kube
                        .get("pods", &format!("{}{suffix}", slot.name))
                        .await
                        .map_err(transport_error)?
                    {
                        self.finish_pod(pod, until).await?;
                    }
                }
                for name in [&slot.name, &format!("{}-gateway", slot.name)] {
                    if let Some(policy) = self
                        .kube
                        .get("networkpolicies", name)
                        .await
                        .map_err(transport_error)?
                    {
                        self.kube
                            .delete("networkpolicies", &policy)
                            .await
                            .map_err(transport_error)?;
                    }
                }
                Ok(())
            },
        )
        .await
        .unwrap_or_else(|_| Err(Error::internal("Sandbox cleanup exceeded its time budget")));
        if result.is_ok() {
            *discarded = true;
        } else {
            self.fail_closed();
        }
        self.state
            .lock()
            .expect("manager state")
            .active
            .remove(&slot.name);
        self.changed.notify_one();
        result
    }
}

fn pod_start(pod: &Value) -> Option<f64> {
    chrono::DateTime::parse_from_rfc3339(pod["status"]["startTime"].as_str()?)
        .ok()
        .map(|value| value.timestamp_millis() as f64 / 1000.0)
}
fn terminal(pod: &Value) -> bool {
    matches!(
        pod["status"]["phase"].as_str(),
        Some("Failed" | "Succeeded")
    )
}
fn expired_object(object: &Value) -> bool {
    object["metadata"]["annotations"][DEADLINE]
        .as_str()
        .and_then(|value| value.parse::<f64>().ok())
        .is_some_and(|value| value <= now())
}

pub(super) async fn read_line<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    maximum: usize,
) -> Result<Vec<u8>> {
    let mut line = Vec::new();
    loop {
        let buffer = reader.fill_buf().await?;
        if buffer.is_empty() {
            return Ok(line);
        }
        let consumed = buffer
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(buffer.len(), |index| index + 1);
        if line.len() + consumed > maximum {
            return Err(Error::internal("Execution event exceeds its size limit"));
        }
        let end = buffer[consumed - 1] == b'\n';
        line.extend_from_slice(&buffer[..consumed]);
        reader.consume(consumed);
        if end {
            return Ok(line);
        }
    }
}

struct Assigned {
    manager: Arc<Manager>,
    slot: Option<Arc<Slot>>,
    run_id: String,
    permit: Option<OwnedSemaphorePermit>,
    claim_pending: bool,
}

impl Drop for Assigned {
    fn drop(&mut self) {
        if self.claim_pending {
            self.manager.state.lock().expect("manager state").reserving -= 1;
        }
        if let Some(slot) = self.slot.take() {
            let manager = self.manager.clone();
            let permit = self.permit.take();
            let run_id = std::mem::take(&mut self.run_id);
            if let Ok(runtime) = tokio::runtime::Handle::try_current() {
                runtime.spawn(async move {
                    let _ = manager.leave(&slot, &run_id, true).await;
                    drop(permit);
                });
            }
        }
    }
}

#[async_trait]
impl Reservation for Assigned {
    async fn execute(
        mut self: Box<Self>,
        payload: Dispatch,
        mode: Mode,
        events: EventSink,
    ) -> Result<Value> {
        let slot = self.slot.as_ref().expect("assigned slot").clone();
        let result = tokio::time::timeout(
            Duration::from_secs(self.manager.config.execution_budget()),
            self.manager.execute_slot(&slot, payload, mode, events),
        )
        .await
        .unwrap_or_else(|_| Err(Error::internal("Execution exceeded its time budget")));
        self.slot = None;
        let abandoned = result.is_err();
        if self.manager.config.shared() {
            self.manager.leave(&slot, &self.run_id, abandoned).await?;
            return result;
        }
        // Tearing down a single-use slot takes seconds and changes nothing the
        // run reports, so the result returns first. The permit stays held until
        // the Pods are gone, so slots never exceed capacity.
        let (manager, permit) = (self.manager.clone(), self.permit.take());
        let run_id = std::mem::take(&mut self.run_id);
        tokio::spawn(async move {
            let _ = manager.leave(&slot, &run_id, abandoned).await;
            drop(permit);
        });
        result
    }
}

#[async_trait]
impl Backend for Manager {
    fn ready(&self) -> bool {
        self.ready.load(Ordering::Acquire) && !self.stopping.is_cancelled()
    }
    fn metrics(&self) -> String {
        let state = self.state.lock().expect("manager state");
        let (runs, load) =
            state
                .active
                .values()
                .fold((0usize, Cost::default()), |(runs, load), slot| {
                    let tenancy = slot.tenancy();
                    (runs + tenancy.runs.len(), load.add(tenancy.load()))
                });
        let boards = self.costs.lock().expect("cost model").boards();
        let pressure = self.placement().0;
        format!(
            "executor_warm_slots {}\nexecutor_warm_target {}\nexecutor_warm_initializing {}\nexecutor_waiting_runs {}\nexecutor_warm_failures_total {}\nexecutor_warm_retiring {}\nexecutor_assignment_seconds_sum {}\nexecutor_assignment_seconds_count {}\nexecutor_active {}\nexecutor_active_slots {}\nexecutor_runs_per_slot {}\nexecutor_memory_stops_total {}\nexecutor_sandbox_memory_exhausted_total {}\nexecutor_slot_cpu_load {}\nexecutor_slot_memory_load_bytes {}\nexecutor_cost_boards {}\nexecutor_node_pressure {}\n",
            state.warm.len(),
            self.config.common.warm_pool_size,
            state.creating,
            state.waiting_runs(),
            state.warm_failures,
            state.retiring,
            state.assignment_seconds,
            state.assignments,
            runs,
            state.active.len(),
            self.config.runs_per_slot,
            state.memory_stops,
            state.sandbox_exhausted,
            load.cpu,
            load.memory as u64,
            boards,
            u8::from(pressure)
        )
    }
    async fn prepare(self: Arc<Self>) -> Result<()> {
        let owner = self
            .kube
            .get("pods", &self.config.pod_name)
            .await
            .map_err(transport_error)?;
        if owner
            .as_ref()
            .and_then(|pod| pod["metadata"]["uid"].as_str())
            != Some(self.config.pod_uid.as_str())
        {
            return Err(Error::internal(
                "Manager Pod ownership could not be verified",
            ));
        }
        self.claims
            .ping()
            .await
            .map_err(|_| Error::internal("Execution assignment registry unavailable"))?;
        self.ready.store(true, Ordering::Release);
        tokio::spawn(self.clone().refill());
        if self.config.shared() && self.config.node_pressure > 0.0 {
            tokio::spawn(self.clone().watch_nodes());
        }
        tokio::spawn(self.sweep());
        Ok(())
    }
    async fn reserve(&self, payload: &Dispatch) -> Result<Box<dyn Reservation>> {
        if !self.ready() {
            return Err(Error::Unavailable);
        }
        let deadline = Instant::now() + Duration::from_secs(self.config.common.admission_wait);
        let permit = crate::acquire_until(&self.capacity, deadline)
            .await
            .ok_or(Error::NoCapacity)?;
        let manager = self.owner.upgrade().ok_or(Error::Unavailable)?;
        let (slot, fresh) = self.assign(payload, deadline).await?;
        let mut reservation = Box::new(Assigned {
            manager,
            slot: Some(slot.clone()),
            run_id: payload.run_id.clone(),
            permit: Some(permit),
            claim_pending: fresh,
        });
        let claim = self.claims.claim(&payload.run_id, &slot.name).await;
        if fresh {
            self.state.lock().expect("manager state").reserving -= 1;
        }
        reservation.claim_pending = false;
        match claim {
            Ok(true) => {}
            other => {
                // No data of this run entered the slot. A lost claim reply
                // still leaves its Redis tombstone retained against replay.
                let mut state = self.state.lock().expect("manager state");
                // Runs packed into a fresh slot meanwhile keep it, and bound it to their app.
                let unused = {
                    let mut tenancy = slot.tenancy();
                    tenancy.runs.remove(&payload.run_id);
                    tenancy.idle_since = now();
                    let unused = fresh && tenancy.admitted == 1;
                    if unused {
                        *tenancy = Tenancy::default();
                    }
                    unused
                };
                if !unused {
                    reservation.slot = None;
                } else if !self.stopping.is_cancelled() {
                    state.active.remove(&slot.name);
                    state.warm.push_back(slot);
                    reservation.slot = None;
                }
                drop(state);
                self.available.notify_waiters();
                return Err(match other {
                    Ok(false) => Error::Cancelled,
                    _ => Error::internal("Execution assignment could not be confirmed"),
                });
            }
        }
        self.changed.notify_one();
        Ok(reservation)
    }
    async fn cancel(&self, run_id: &str) -> Result<Value> {
        if !safe_id(run_id) {
            return Err(Error::invalid("Invalid run identifier"));
        }
        let result = async {
            match self
                .kube
                .request(
                    Method::POST,
                    "configmaps",
                    None,
                    Some(self.config.cancellation(run_id)),
                    &[],
                )
                .await
            {
                Ok(_) | Err(TransportError::Status(409)) => {}
                Err(error) => return Err(transport_error(error)),
            }
            let installation = &self.config.common.installation;
            let mut pods = HashMap::new();
            for pod in self
                .kube
                .list(
                    "pods",
                    &format!("{INSTALLATION}={installation},{RUN}={}", run_hash(run_id)),
                )
                .await
                .map_err(transport_error)?
            {
                if let Some(name) = pod["metadata"]["name"].as_str() {
                    pods.insert(name.to_owned(), pod);
                }
            }
            let claimed = self
                .claims
                .slot(run_id)
                .await
                .map_err(|_| Error::internal("Execution assignment registry unavailable"))?;
            if let Some(slot) = claimed.filter(|slot| safe_id(slot)) {
                for name in [format!("{slot}-runner"), format!("{slot}-gateway")] {
                    if let Some(pod) = self.kube.get("pods", &name).await.map_err(transport_error)? {
                        pods.insert(name, pod);
                    }
                }
            }
            let until = Instant::now() + Duration::from_secs(self.config.common.cleanup_timeout);
            for (name, pod) in pods {
                match pod["metadata"]["annotations"]["flow-like.io/run-id"].as_str() {
                    Some(bound) if bound == run_id => self.finish_pod(pod, until).await?,
                    Some(_) => {}
                    // A slot not bound to one run may host others: end only this
                    // run, and the slot only when that fails. The slot answers
                    // for runs it no longer holds, so a late cancel is a no-op.
                    None => {
                        if self.release_shared(&pod, run_id).await.is_err() {
                            tracing::warn!(
                                run_id = crate::diagnostic_run_id(run_id),
                                pod = %name,
                                "Could not cancel a run inside its shared slot; terminating the slot"
                            );
                            self.finish_pod(pod, until).await?;
                        }
                    }
                }
            }
            Ok(json!({"run_id":run_id,"terminated":true}))
        }
        .await;
        if result.is_err() {
            self.fail_closed();
        }
        result
    }
    async fn shutdown(&self) -> Result<()> {
        self.fail_closed();
        let until = Instant::now() + Duration::from_secs(self.config.common.budget() + 60);
        let unused = {
            self.state
                .lock()
                .expect("manager state")
                .warm
                .drain(..)
                .collect::<Vec<_>>()
        };
        for slot in unused {
            self.discard(&slot).await?;
        }
        for slot in self.idle_shared_slots() {
            self.discard(&slot).await?;
        }
        loop {
            let done = {
                let state = self.state.lock().expect("manager state");
                state.active.is_empty() && state.creating == 0
            };
            if done {
                return Ok(());
            }
            if Instant::now() >= until {
                return Err(Error::internal("Sandbox drain exceeded its time budget"));
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

#[cfg(test)]
mod tests;
