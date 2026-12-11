//! WASIX runs in worker processes: the same executable started with [`WORKER_ARG`], one run at
//! a time each. Wasmer stops code that makes no syscalls only on unix (with a signal), so on
//! Windows a compute loop running in the app could never be stopped; a worker can always be
//! killed. A worker keeps each run's wall time itself, as an in-process host does. One that
//! overruns it by [`OVERRUN_GRACE`], or that ends a run which timed out or was cancelled (its
//! program may still be spinning on Windows), is killed, and the next run starts a fresh one. A
//! crashing guest takes down a worker, never the app.
//!
//! Protocol: one JSON object per line, [`ToWorker`] on the worker's stdin and [`FromWorker`]
//! on its stdout. A message starts at the first `{` of its line, since whatever printed before the
//! worker began serving may have left a line open; other lines are ignored. A worker exits when
//! its stdin closes.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};
use tokio::sync::{Semaphore, SemaphorePermit, mpsc};

use super::wasix::{DirFailure, DirOutput, DirRun, RunPhase, local_host};

/// The first argument that makes a binary serve as a worker; the data directory follows.
pub const WORKER_ARG: &str = "--flow-like-wasix-worker";
/// Tests: a worker started with this set ignores the runs' wall time, as a Windows worker does
/// for code that makes no syscalls, so only the pool can stop it.
pub const IGNORE_WALL_TIME_ENV: &str = "FLOW_LIKE_WASIX_WORKER_IGNORES_WALL_TIME";

/// How long past its wall time a run may take to wind down before its worker is killed.
const OVERRUN_GRACE: Duration = Duration::from_secs(10);
/// First use downloads and compiles the runtime inside the worker.
const LOAD_LIMIT: Duration = Duration::from_secs(30 * 60);
const STORE_LIMIT: Duration = Duration::from_secs(120);
const POLL: Duration = Duration::from_millis(100);
const MAX_WORKERS: usize = 3;
const MAX_IDLE: usize = 2;
const IDLE_LIMIT: Duration = Duration::from_secs(10 * 60);
const KILL_WAIT: Duration = Duration::from_secs(5);
const STDERR_TAIL: usize = 8 * 1024;
const IGNORED_WALL_TIME: Duration = Duration::from_secs(24 * 60 * 60);

/// How to start a worker.
#[derive(Debug, Clone)]
pub struct WorkerCommand {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub env: Vec<(OsString, OsString)>,
}

static ENABLED: OnceLock<PathBuf> = OnceLock::new();

/// The data directory to serve, when this process was started as a worker.
pub fn requested() -> Option<PathBuf> {
    let mut args = std::env::args_os().skip(1);
    if args.next()? != WORKER_ARG {
        return None;
    }
    args.next().map(PathBuf::from)
}

/// Makes [`super::wasix::shared_wasix`] run programs in workers of this executable. Only for a
/// binary whose `main` first serves [`requested`] with [`serve_blocking`] or [`serve`].
pub fn enable() -> std::io::Result<()> {
    let exe = std::env::current_exe()?;
    let _ = ENABLED.set(exe);
    Ok(())
}

pub(super) fn enabled_command(data_dir: &Path) -> Option<WorkerCommand> {
    ENABLED.get().map(|exe| WorkerCommand {
        program: exe.clone(),
        args: vec![WORKER_ARG.into(), data_dir.as_os_str().to_owned()],
        env: Vec::new(),
    })
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ToWorker {
    Run { run: Box<DirRun> },
    Cancel,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum FromWorker {
    Started,
    Ran,
    Done {
        result: Result<DirOutput, DirFailure>,
    },
}

/// [`serve`] on a runtime of its own; returns the process exit code.
pub fn serve_blocking(data_dir: PathBuf) -> i32 {
    match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime.block_on(serve(data_dir)),
        Err(error) => {
            eprintln!("The sandbox worker could not start its runtime: {error}");
            1
        }
    }
}

/// Runs what arrives on stdin over `data_dir` until stdin closes; returns the exit code.
pub async fn serve(data_dir: PathBuf) -> i32 {
    let host = Arc::new(local_host(&data_dir));
    let ignore_wall_time = std::env::var_os(IGNORE_WALL_TIME_ENV).is_some();
    let (sender, mut outgoing) = mpsc::unbounded_channel::<FromWorker>();
    let writer = tokio::spawn(async move {
        let mut stdout = tokio::io::stdout();
        while let Some(message) = outgoing.recv().await {
            let Ok(mut line) = serde_json::to_string(&message) else {
                continue;
            };
            line.push('\n');
            if stdout.write_all(line.as_bytes()).await.is_err() || stdout.flush().await.is_err() {
                break;
            }
        }
    });
    let cancelled = Arc::new(AtomicBool::new(false));
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        match serde_json::from_str::<ToWorker>(&line) {
            Ok(ToWorker::Run { run }) => {
                let mut run = *run;
                if ignore_wall_time {
                    run.wall_time_ms = IGNORED_WALL_TIME.as_millis() as u64;
                }
                cancelled.store(false, Ordering::SeqCst);
                let (host, sender, cancelled) = (host.clone(), sender.clone(), cancelled.clone());
                tokio::spawn(async move {
                    let progress = sender.clone();
                    let result = host
                        .run_dir_here(run, &|| cancelled.load(Ordering::SeqCst), &move |phase| {
                            let _ = progress.send(match phase {
                                RunPhase::Started => FromWorker::Started,
                                RunPhase::Ran => FromWorker::Ran,
                            });
                        })
                        .await;
                    let _ = sender.send(FromWorker::Done { result });
                });
            }
            Ok(ToWorker::Cancel) => cancelled.store(true, Ordering::SeqCst),
            Err(error) => eprintln!("The sandbox worker got an unreadable message: {error}"),
        }
    }
    drop(sender);
    writer.abort();
    0
}

/// Workers of one host: at most [`MAX_WORKERS`] at once, idle ones kept for the next run.
pub(super) struct WorkerPool {
    command: WorkerCommand,
    idle: Arc<Mutex<Vec<(Worker, Instant)>>>,
    slots: Semaphore,
}

impl WorkerPool {
    pub(super) fn new(command: WorkerCommand) -> Self {
        Self {
            command,
            idle: Arc::new(Mutex::new(Vec::new())),
            slots: Semaphore::new(MAX_WORKERS),
        }
    }

    pub(super) async fn run(
        &self,
        run: DirRun,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<DirOutput, DirFailure> {
        let began = Instant::now();
        let Some(_slot) = self.slot(cancelled).await? else {
            return stopped(Phase::Loading, true, began);
        };
        let wall_time = Duration::from_millis(run.wall_time_ms);
        let message = ToWorker::Run { run: Box::new(run) };
        let mut worker = match self.idle_worker() {
            Some(worker) => worker,
            None => self.spawn()?,
        };
        if worker.send(&message).await.is_err() {
            worker.kill().await;
            worker = self.spawn()?;
            if let Err(error) = worker.send(&message).await {
                worker.kill().await;
                return Err(DirFailure::NotStarted(format!(
                    "The sandbox process did not take the run: {error}"
                )));
            }
        }
        match worker.follow(wall_time, cancelled).await {
            Followed::Done { result, reusable } => {
                if reusable {
                    self.park(worker);
                } else {
                    worker.kill().await;
                }
                result
            }
            Followed::Stopped(result) => {
                worker.kill().await;
                result
            }
        }
    }

    /// A free worker slot, or `None` once the run is cancelled while it waits for one.
    async fn slot(
        &self,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<Option<SemaphorePermit<'_>>, DirFailure> {
        let mut tick = tokio::time::interval(POLL);
        loop {
            tokio::select! {
                permit = self.slots.acquire() => {
                    return permit.map(Some).map_err(|_| {
                        DirFailure::NotStarted("The sandbox is shutting down".to_string())
                    });
                }
                _ = tick.tick() => if cancelled() { return Ok(None) },
            }
        }
    }

    fn spawn(&self) -> Result<Worker, DirFailure> {
        Worker::spawn(&self.command).map_err(|error| {
            DirFailure::NotStarted(format!(
                "The sandbox process '{}' could not start: {error}",
                self.command.program.display()
            ))
        })
    }

    fn idle_worker(&self) -> Option<Worker> {
        let mut idle = self
            .idle
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        idle.retain(|(_, since)| since.elapsed() < IDLE_LIMIT);
        while let Some((mut worker, _)) = idle.pop() {
            if matches!(worker.child.try_wait(), Ok(None)) {
                return Some(worker);
            }
        }
        None
    }

    /// Keeps `worker` for the next run; dropped (and so killed) once idle for [`IDLE_LIMIT`].
    fn park(&self, worker: Worker) {
        {
            let mut idle = self
                .idle
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            idle.retain(|(_, since)| since.elapsed() < IDLE_LIMIT);
            if idle.len() >= MAX_IDLE {
                return;
            }
            idle.push((worker, Instant::now()));
        }
        let idle = Arc::downgrade(&self.idle);
        tokio::spawn(async move {
            tokio::time::sleep(IDLE_LIMIT + POLL).await;
            if let Some(idle) = idle.upgrade() {
                idle.lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .retain(|(_, since)| since.elapsed() < IDLE_LIMIT);
            }
        });
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Loading,
    Running,
    Storing,
}

enum Followed {
    /// The worker answered; `reusable` when nothing of the run can still be running in it.
    Done {
        result: Result<DirOutput, DirFailure>,
        reusable: bool,
    },
    /// The worker has to go: it overran, was cancelled without stopping, or died.
    Stopped(Result<DirOutput, DirFailure>),
}

struct Worker {
    child: Child,
    stdin: ChildStdin,
    lines: Lines<BufReader<ChildStdout>>,
    stderr: Arc<Mutex<VecDeque<u8>>>,
}

impl Worker {
    fn spawn(command: &WorkerCommand) -> std::io::Result<Self> {
        let mut process = Command::new(&command.program);
        process
            .args(&command.args)
            .envs(command.env.iter().map(|(key, value)| (key, value)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        process.creation_flags(CREATE_NO_WINDOW);
        let mut child = process.spawn()?;
        let missing = || std::io::Error::other("a pipe of the sandbox process is missing");
        let stdin = child.stdin.take().ok_or_else(missing)?;
        let stdout = child.stdout.take().ok_or_else(missing)?;
        let stderr = child.stderr.take().ok_or_else(missing)?;
        let tail = Arc::new(Mutex::new(VecDeque::new()));
        tokio::spawn(keep_tail(stderr, tail.clone()));
        Ok(Self {
            child,
            stdin,
            lines: BufReader::new(stdout).lines(),
            stderr: tail,
        })
    }

    async fn send(&mut self, message: &ToWorker) -> std::io::Result<()> {
        let mut line = serde_json::to_vec(message).map_err(std::io::Error::other)?;
        line.push(b'\n');
        self.stdin.write_all(&line).await?;
        self.stdin.flush().await
    }

    async fn follow(
        &mut self,
        wall_time: Duration,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Followed {
        let began = Instant::now();
        let mut phase = Phase::Loading;
        let mut deadline = began + LOAD_LIMIT;
        let mut cancel_sent = false;
        let mut tick = tokio::time::interval(POLL);
        loop {
            tokio::select! {
                line = self.lines.next_line() => {
                    let Ok(Some(line)) = line else {
                        return Followed::Stopped(self.ended(phase, began).await);
                    };
                    match message(&line) {
                        Some(FromWorker::Started) => {
                            phase = Phase::Running;
                            let overrun = Instant::now() + wall_time + OVERRUN_GRACE;
                            deadline = if cancel_sent { deadline.min(overrun) } else { overrun };
                        }
                        Some(FromWorker::Ran) => {
                            phase = Phase::Storing;
                            deadline = Instant::now() + STORE_LIMIT;
                        }
                        Some(FromWorker::Done { result }) => {
                            let reusable = match &result {
                                Ok(output) => !output.timed_out && !output.cancelled,
                                Err(_) => true,
                            };
                            return Followed::Done { result, reusable };
                        }
                        None => tracing::debug!("sandbox worker stdout: {line}"),
                    }
                }
                _ = tick.tick() => {
                    let now = Instant::now();
                    if !cancel_sent && phase != Phase::Storing && cancelled() {
                        cancel_sent = true;
                        let _ = self.send(&ToWorker::Cancel).await;
                        deadline = deadline.min(now + OVERRUN_GRACE);
                    }
                    if now >= deadline {
                        return Followed::Stopped(stopped(phase, cancel_sent, began));
                    }
                }
            }
        }
    }

    /// What to report when the worker's stdout closed before it answered.
    async fn ended(&mut self, phase: Phase, began: Instant) -> Result<DirOutput, DirFailure> {
        let status = tokio::time::timeout(KILL_WAIT, self.child.wait()).await;
        tokio::time::sleep(POLL).await;
        let tail = self.stderr_tail();
        let status = match status {
            Ok(Ok(status)) => format!(" ({status})"),
            _ => String::new(),
        };
        tracing::warn!("A sandbox worker ended unexpectedly{status}: {tail}");
        let detail = if tail.is_empty() {
            String::new()
        } else {
            format!(": {tail}")
        };
        match phase {
            Phase::Loading => Err(DirFailure::Unavailable(format!(
                "The sandbox process ended while starting{status}{detail}"
            ))),
            Phase::Running | Phase::Storing => Ok(DirOutput {
                error: Some(format!(
                    "The sandbox process ended unexpectedly{status}{detail}"
                )),
                duration_ms: elapsed_ms(began),
                ..DirOutput::default()
            }),
        }
    }

    fn stderr_tail(&self) -> String {
        let tail = self
            .stderr
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let bytes: Vec<u8> = tail.iter().copied().collect();
        String::from_utf8_lossy(&bytes).trim().to_string()
    }

    async fn kill(mut self) {
        let _ = self.child.start_kill();
        let _ = tokio::time::timeout(KILL_WAIT, self.child.wait()).await;
    }
}

/// The message on one line of a worker's stdout.
fn message(line: &str) -> Option<FromWorker> {
    serde_json::from_str(&line[line.find('{')?..]).ok()
}

/// What to report for a run whose worker is killed at its deadline.
fn stopped(phase: Phase, cancelled: bool, began: Instant) -> Result<DirOutput, DirFailure> {
    let duration_ms = elapsed_ms(began);
    if cancelled {
        return Ok(DirOutput {
            cancelled: true,
            stderr: "[sandbox] The program was stopped".to_string(),
            duration_ms,
            ..DirOutput::default()
        });
    }
    match phase {
        Phase::Loading => Err(DirFailure::Unavailable(format!(
            "The sandbox did not get ready within {} minutes",
            LOAD_LIMIT.as_secs() / 60
        ))),
        Phase::Running => Ok(DirOutput {
            timed_out: true,
            stderr: "[sandbox] The program did not stop at its time limit; its process was killed"
                .to_string(),
            duration_ms,
            ..DirOutput::default()
        }),
        Phase::Storing => Ok(DirOutput {
            store_error: Some(format!(
                "copying the changed files back took longer than {} s",
                STORE_LIMIT.as_secs()
            )),
            duration_ms,
            ..DirOutput::default()
        }),
    }
}

fn elapsed_ms(since: Instant) -> u64 {
    u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// Drains a worker's stderr, keeping its last [`STDERR_TAIL`] bytes for crash reports.
async fn keep_tail(mut stderr: ChildStderr, tail: Arc<Mutex<VecDeque<u8>>>) {
    let mut buffer = [0u8; 4096];
    while let Ok(read) = stderr.read(&mut buffer).await {
        if read == 0 {
            break;
        }
        let mut tail = tail.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        tail.extend(&buffer[..read]);
        let excess = tail.len().saturating_sub(STDERR_TAIL);
        tail.drain(..excess);
    }
}

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_run() -> DirRun {
        DirRun {
            command: "python".to_string(),
            args: vec!["-c".to_string(), "print('a\\nb')".to_string()],
            env: vec![("HOME".to_string(), "/tmp".to_string())],
            cwd: Some("/flow/out".to_string()),
            stdin: "line one\nline two".to_string(),
            dir: PathBuf::from("/tmp/run"),
            guest_dir: "/flow".to_string(),
            max_files: 10,
            max_file_bytes: 1,
            max_total_bytes: 2,
            file_budget: 3,
            layer: super::super::wasix::LayerUse::Optional,
            hosts: Some(vec!["example.com".to_string()]),
            wall_time_ms: 5,
            output_bytes: 6,
            micropip: true,
        }
    }

    #[test]
    fn messages_round_trip_as_single_lines() {
        let line = serde_json::to_string(&ToWorker::Run {
            run: Box::new(sample_run()),
        })
        .unwrap();
        assert!(!line.contains('\n'));
        let ToWorker::Run { run } = serde_json::from_str(&line).unwrap() else {
            panic!("not a run: {line}");
        };
        assert_eq!(run.stdin, "line one\nline two");
        assert_eq!(run.hosts, Some(vec!["example.com".to_string()]));

        let done = FromWorker::Done {
            result: Err(DirFailure::Unavailable("no".to_string())),
        };
        let line = serde_json::to_string(&done).unwrap();
        assert!(matches!(
            serde_json::from_str(&line).unwrap(),
            FromWorker::Done {
                result: Err(DirFailure::Unavailable(_))
            }
        ));
    }

    #[test]
    fn a_message_is_read_past_text_left_open_on_its_line() {
        assert!(matches!(
            message("test worker_entry ... {\"type\":\"started\"}"),
            Some(FromWorker::Started)
        ));
        assert!(matches!(
            message("{\"type\":\"ran\"}"),
            Some(FromWorker::Ran)
        ));
        assert!(message("running 1 test").is_none());
        assert!(message("{\"type\":\"unknown\"}").is_none());
    }

    #[test]
    fn only_the_worker_argument_makes_a_worker() {
        assert_eq!(requested(), None);
    }

    /// `cat` workers never answer, so they hold every slot until their runs are cancelled.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_run_waiting_for_a_free_worker_stops_when_cancelled() {
        let pool = Arc::new(WorkerPool::new(WorkerCommand {
            program: "cat".into(),
            args: Vec::new(),
            env: Vec::new(),
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let busy: Vec<_> = (0..MAX_WORKERS)
            .map(|_| {
                let (pool, stop) = (pool.clone(), stop.clone());
                tokio::spawn(async move {
                    pool.run(sample_run(), &|| stop.load(Ordering::SeqCst))
                        .await
                })
            })
            .collect();
        tokio::time::sleep(Duration::from_millis(300)).await;

        let began = Instant::now();
        let waiting = pool.run(sample_run(), &|| true).await.unwrap();
        assert!(waiting.cancelled, "{waiting:?}");
        assert!(
            began.elapsed() < Duration::from_secs(2),
            "{:?}",
            began.elapsed()
        );

        stop.store(true, Ordering::SeqCst);
        for run in busy {
            let output = run.await.unwrap().unwrap();
            assert!(output.cancelled, "{output:?}");
        }
    }

    #[test]
    fn a_killed_run_says_why() {
        let began = Instant::now();
        let timed_out = stopped(Phase::Running, false, began).unwrap();
        assert!(timed_out.timed_out && timed_out.stderr.contains("time limit"));
        let cancelled = stopped(Phase::Running, true, began).unwrap();
        assert!(cancelled.cancelled && !cancelled.timed_out);
        assert!(matches!(
            stopped(Phase::Loading, false, began),
            Err(DirFailure::Unavailable(_))
        ));
        assert!(
            stopped(Phase::Storing, false, began)
                .unwrap()
                .store_error
                .is_some()
        );
    }
}
