//! Memory watchdog. A run that outgrows its instance is cancelled with a clear outcome instead of
//! vanishing when the platform kills the process; the API retries it on the next instance size.
//!
//! Every run registers in [`ActiveRuns`]. One sampler per process reads the resident set and, at
//! [`EXHAUSTION_FRACTION`] of the limit, cancels the most recently started run: it is the one that
//! allocated last, and with several runs per invocation the older ones are the closest to done.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use flow_like_types::tokio_util::sync::CancellationToken;

pub const EXHAUSTION_FRACTION: f64 = 0.92;
const SAMPLE_INTERVAL: Duration = Duration::from_millis(200);
/// A cancelled run needs time to unwind and free its memory before the next one is judged.
const CANCEL_COOLDOWN: Duration = Duration::from_secs(5);
const BYTES_PER_MB: u64 = 1024 * 1024;

pub const MEMORY_EXHAUSTED_MESSAGE: &str = "Memory exhausted";

/// The error a cancelled run ends with; the API recognises the prefix.
pub fn exhausted_message(memory: MemoryReport) -> String {
    match (memory.peak_mb, memory.limit_mb) {
        (Some(peak), Some(limit)) => {
            format!(
                "{MEMORY_EXHAUSTED_MESSAGE}: the run used {peak} MB of the {limit} MB available"
            )
        }
        _ => MEMORY_EXHAUSTED_MESSAGE.to_string(),
    }
}

/// The memory limit in bytes: Lambda's configured size, else the cgroup v2 then v1 limit.
pub fn parse_limit_bytes(
    lambda_mb: Option<&str>,
    cgroup_v2: Option<&str>,
    cgroup_v1: Option<&str>,
) -> Option<u64> {
    let lambda = lambda_mb
        .and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|mb| *mb > 0)
        .map(|mb| mb * BYTES_PER_MB);
    let cgroup = |raw: Option<&str>| {
        raw.map(str::trim)
            .filter(|value| *value != "max")
            .and_then(|value| value.parse::<u64>().ok())
            .filter(|bytes| *bytes > 0 && *bytes < (1 << 60))
    };
    lambda
        .or_else(|| cgroup(cgroup_v2))
        .or_else(|| cgroup(cgroup_v1))
}

pub fn limit_bytes() -> Option<u64> {
    static LIMIT: OnceLock<Option<u64>> = OnceLock::new();
    *LIMIT.get_or_init(|| {
        let read = |path: &str| std::fs::read_to_string(path).ok();
        parse_limit_bytes(
            std::env::var("AWS_LAMBDA_FUNCTION_MEMORY_SIZE")
                .ok()
                .as_deref(),
            read("/sys/fs/cgroup/memory.max").as_deref(),
            read("/sys/fs/cgroup/memory/memory.limit_in_bytes").as_deref(),
        )
    })
}

/// Resident set of this process in bytes (Linux; `None` elsewhere).
pub fn resident_bytes() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    parse_vm_rss(&status)
}

fn parse_vm_rss(status: &str) -> Option<u64> {
    let line = status.lines().find(|line| line.starts_with("VmRSS:"))?;
    let kb: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kb * 1024)
}

/// Where this process runs, for the run log.
pub fn host_kind() -> Option<String> {
    let arm = std::env::consts::ARCH == "aarch64";
    let env = |name: &str| std::env::var_os(name).is_some();
    let kind = if env("AWS_LAMBDA_FUNCTION_NAME") {
        if arm {
            "aws-lambda-arm64"
        } else {
            "aws-lambda"
        }
    } else if env("KUBERNETES_SERVICE_HOST") {
        "kubernetes"
    } else if env("CONTAINER_APP_NAME")
        || env("FUNCTIONS_WORKER_RUNTIME")
        || env("WEBSITE_SITE_NAME")
    {
        "azure"
    } else if env("K_SERVICE") || env("CLOUD_RUN_JOB") {
        "gcp"
    } else if std::path::Path::new("/.dockerenv").exists() {
        "docker"
    } else {
        return None;
    };
    Some(kind.to_string())
}

struct Entry {
    run_id: String,
    token: CancellationToken,
    exhausted: Arc<std::sync::atomic::AtomicBool>,
    peak_bytes: Arc<std::sync::atomic::AtomicU64>,
}

/// The runs currently executing in this process, oldest first.
#[derive(Default)]
pub struct ActiveRuns {
    entries: Mutex<Vec<Entry>>,
    last_cancel: Mutex<Option<std::time::Instant>>,
}

/// What the watchdog saw of one run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemoryReport {
    pub peak_mb: Option<u32>,
    pub limit_mb: Option<u32>,
    pub exhausted: bool,
}

pub struct RunMemory {
    registry: &'static ActiveRuns,
    run_id: String,
    exhausted: Arc<std::sync::atomic::AtomicBool>,
    peak_bytes: Arc<std::sync::atomic::AtomicU64>,
    limit: Option<u64>,
}

impl ActiveRuns {
    fn register(
        &self,
        run_id: &str,
        token: CancellationToken,
    ) -> (
        Arc<std::sync::atomic::AtomicBool>,
        Arc<std::sync::atomic::AtomicU64>,
    ) {
        let exhausted = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let peak = Arc::new(std::sync::atomic::AtomicU64::new(0));
        self.entries.lock().expect("active runs").push(Entry {
            run_id: run_id.to_string(),
            token,
            exhausted: exhausted.clone(),
            peak_bytes: peak.clone(),
        });
        (exhausted, peak)
    }

    fn remove(&self, run_id: &str) {
        self.entries
            .lock()
            .expect("active runs")
            .retain(|entry| entry.run_id != run_id);
    }

    /// Cancels the most recently started run that is not already cancelled and returns its id.
    pub fn cancel_newest(&self) -> Option<String> {
        let entries = self.entries.lock().expect("active runs");
        let entry = entries
            .iter()
            .rev()
            .find(|entry| !entry.exhausted.load(Ordering::SeqCst))?;
        entry.exhausted.store(true, Ordering::SeqCst);
        entry.token.cancel();
        Some(entry.run_id.clone())
    }

    fn note_resident(&self, resident: u64) {
        for entry in self.entries.lock().expect("active runs").iter() {
            entry.peak_bytes.fetch_max(resident, Ordering::SeqCst);
        }
    }

    pub fn len(&self) -> usize {
        self.entries.lock().expect("active runs").len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// One watchdog step with a known resident size and limit; returns the run it cancelled.
    pub fn check(&self, resident: u64, limit: Option<u64>) -> Option<String> {
        self.check_at(resident, limit, std::time::Instant::now())
    }

    fn check_at(
        &self,
        resident: u64,
        limit: Option<u64>,
        now: std::time::Instant,
    ) -> Option<String> {
        self.note_resident(resident);
        let limit = limit?;
        if (resident as f64) < limit as f64 * EXHAUSTION_FRACTION {
            return None;
        }
        let mut last_cancel = self.last_cancel.lock().expect("last cancel");
        if last_cancel.is_some_and(|at| now.duration_since(at) < CANCEL_COOLDOWN) {
            return None;
        }
        let cancelled = self.cancel_newest()?;
        *last_cancel = Some(now);
        Some(cancelled)
    }
}

fn registry() -> &'static ActiveRuns {
    static REGISTRY: OnceLock<ActiveRuns> = OnceLock::new();
    static SAMPLER: OnceLock<()> = OnceLock::new();
    let registry = REGISTRY.get_or_init(ActiveRuns::default);
    SAMPLER.get_or_init(|| {
        if resident_bytes().is_none() {
            return;
        }
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                loop {
                    tokio::time::sleep(SAMPLE_INTERVAL).await;
                    if registry.is_empty() {
                        continue;
                    }
                    let Some(resident) = resident_bytes() else {
                        continue;
                    };
                    if let Some(run_id) = registry.check(resident, limit_bytes()) {
                        tracing::error!(
                            run_id = %run_id,
                            resident_mb = resident / BYTES_PER_MB,
                            "Memory limit nearly reached; cancelling the most recently started run"
                        );
                    }
                }
            });
        }
    });
    registry
}

/// Registers a run with the watchdog; dropping the guard removes it.
pub fn watch_run(run_id: &str, token: &CancellationToken) -> RunMemory {
    let registry = registry();
    let (exhausted, peak_bytes) = registry.register(run_id, token.clone());
    RunMemory {
        registry,
        run_id: run_id.to_string(),
        exhausted,
        peak_bytes,
        limit: limit_bytes(),
    }
}

impl RunMemory {
    pub fn report(&self) -> MemoryReport {
        let to_mb = |bytes: u64| u32::try_from(bytes.div_ceil(BYTES_PER_MB)).unwrap_or(u32::MAX);
        let peak = self.peak_bytes.load(Ordering::SeqCst);
        MemoryReport {
            peak_mb: (peak > 0).then(|| to_mb(peak)),
            limit_mb: self.limit.map(to_mb),
            exhausted: self.exhausted.load(Ordering::SeqCst),
        }
    }
}

impl Drop for RunMemory {
    fn drop(&mut self) {
        self.registry.remove(&self.run_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_limit_prefers_lambda_then_cgroup_v2_then_v1() {
        assert_eq!(
            parse_limit_bytes(Some("2048"), Some("1000"), None),
            Some(2048 * BYTES_PER_MB)
        );
        assert_eq!(
            parse_limit_bytes(None, Some("1073741824\n"), None),
            Some(1 << 30)
        );
        assert_eq!(
            parse_limit_bytes(None, Some("max\n"), Some("536870912")),
            Some(536_870_912)
        );
        assert_eq!(
            parse_limit_bytes(None, Some("max"), Some("9223372036854771712")),
            None
        );
        assert_eq!(parse_limit_bytes(Some("0"), None, None), None);
        assert_eq!(parse_limit_bytes(Some("abc"), None, None), None);
    }

    #[test]
    fn vm_rss_is_read_in_kilobytes() {
        assert_eq!(
            parse_vm_rss("Name:\tx\nVmRSS:\t  2048 kB\nThreads:\t3"),
            Some(2048 * 1024)
        );
        assert_eq!(parse_vm_rss("Name:\tx"), None);
    }

    fn registry_with(ids: &[&str]) -> (ActiveRuns, Vec<CancellationToken>) {
        let registry = ActiveRuns::default();
        let tokens: Vec<_> = ids.iter().map(|_| CancellationToken::new()).collect();
        for (id, token) in ids.iter().zip(&tokens) {
            registry.register(id, token.clone());
        }
        (registry, tokens)
    }

    #[test]
    fn the_most_recently_started_run_is_cancelled_first() {
        let (registry, tokens) = registry_with(&["a", "b", "c"]);
        assert_eq!(registry.cancel_newest().as_deref(), Some("c"));
        assert_eq!(registry.cancel_newest().as_deref(), Some("b"));
        assert!(tokens[2].is_cancelled() && tokens[1].is_cancelled() && !tokens[0].is_cancelled());
    }

    #[test]
    fn nothing_is_cancelled_below_the_threshold_or_without_a_limit() {
        let (registry, tokens) = registry_with(&["a"]);
        assert_eq!(registry.check(900, Some(1000)), None);
        assert_eq!(registry.check(999, None), None);
        assert!(!tokens[0].is_cancelled());
        assert_eq!(registry.check(930, Some(1000)).as_deref(), Some("a"));
        assert!(tokens[0].is_cancelled());
    }

    #[test]
    fn one_cancel_gets_time_to_free_memory_before_the_next() {
        let (registry, tokens) = registry_with(&["a", "b"]);
        let start = std::time::Instant::now();
        assert_eq!(
            registry.check_at(950, Some(1000), start).as_deref(),
            Some("b")
        );
        assert_eq!(
            registry.check_at(950, Some(1000), start + Duration::from_secs(1)),
            None
        );
        assert!(!tokens[0].is_cancelled());
        assert_eq!(
            registry
                .check_at(950, Some(1000), start + CANCEL_COOLDOWN)
                .as_deref(),
            Some("a")
        );
    }

    #[test]
    fn a_removed_run_is_never_cancelled() {
        let (registry, tokens) = registry_with(&["a", "b"]);
        registry.remove("b");
        assert_eq!(registry.cancel_newest().as_deref(), Some("a"));
        assert!(tokens[0].is_cancelled() && !tokens[1].is_cancelled());
    }
}
