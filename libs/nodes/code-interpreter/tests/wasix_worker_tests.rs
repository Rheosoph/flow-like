//! WASIX runs in worker processes, as desktop and devices run them. The test binary is its own
//! worker: [`worker_entry`] serves when [`WORKER_DIR_ENV`] names a data directory. Runs with
//! `SANDBOX_TEST_WASIX=1` and fetches the runtime into `$TMPDIR/flow-wasix-tests` on first use.

#![cfg(feature = "wasix")]

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use flow_like_catalog_code_interpreter::sandbox::wasix::{
    DirFailure, DirOutput, DirRun, LayerUse, WasixHost,
};
use flow_like_catalog_code_interpreter::sandbox::wasix_worker::{
    IGNORE_WALL_TIME_ENV, WorkerCommand, serve_blocking,
};
use flow_like_catalog_code_interpreter::sandbox::{Language, SandboxRequest, SandboxStatus};

const WORKER_DIR_ENV: &str = "FLOW_LIKE_TEST_WASIX_WORKER_DIR";

#[test]
fn worker_entry() {
    if let Some(dir) = std::env::var_os(WORKER_DIR_ENV) {
        std::process::exit(serve_blocking(dir.into()));
    }
}

fn data_dir() -> PathBuf {
    std::env::temp_dir().join("flow-wasix-tests")
}

/// A host whose runs go to workers of this test binary; with `ignore_wall_time` the workers
/// leave stopping an overrunning program to the pool, as on Windows.
fn host(ignore_wall_time: bool) -> Option<WasixHost> {
    if std::env::var("SANDBOX_TEST_WASIX").as_deref() != Ok("1") {
        eprintln!("SANDBOX_TEST_WASIX is not 1; skipping");
        return None;
    }
    let mut env: Vec<(OsString, OsString)> =
        vec![(WORKER_DIR_ENV.into(), data_dir().into_os_string())];
    if ignore_wall_time {
        env.push((IGNORE_WALL_TIME_ENV.into(), "1".into()));
    }
    let command = WorkerCommand {
        program: std::env::current_exe().expect("the test binary's path"),
        args: ["worker_entry", "--exact", "--nocapture", "--test-threads=1"]
            .map(OsString::from)
            .to_vec(),
        env,
    };
    Some(WasixHost::new(data_dir()).with_workers(command))
}

fn shell(dir: &Path, script: &str, wall_time: Duration) -> DirRun {
    DirRun {
        command: "bash".to_string(),
        args: vec!["-c".to_string(), script.to_string()],
        env: vec![("HOME".to_string(), "/workspace".to_string())],
        cwd: Some("/workspace".to_string()),
        stdin: String::new(),
        dir: dir.to_path_buf(),
        guest_dir: "/workspace".to_string(),
        max_files: 1_000,
        max_file_bytes: 16 << 20,
        max_total_bytes: 64 << 20,
        file_budget: 256 << 20,
        layer: LayerUse::Optional,
        hosts: None,
        wall_time_ms: wall_time.as_millis() as u64,
        output_bytes: 64 << 10,
        micropip: false,
    }
}

fn spin(dir: &Path, wall_time: Duration) -> DirRun {
    DirRun {
        command: "python".to_string(),
        args: vec![
            "-c".to_string(),
            "print('spinning', flush=True)\nwhile True: pass".to_string(),
        ],
        layer: LayerUse::Required,
        ..shell(dir, "", wall_time)
    }
}

async fn run(host: &WasixHost, run: DirRun, cancel_after: Option<Duration>) -> DirOutput {
    let began = Instant::now();
    let cancelled = move || cancel_after.is_some_and(|after| began.elapsed() >= after);
    match host.run_dir(run, &cancelled).await {
        Ok(output) => output,
        Err(DirFailure::Unavailable(error)) => panic!("the sandbox is unavailable: {error}"),
        Err(DirFailure::NotStarted(error)) => panic!("the run did not start: {error}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn python_runs_in_a_worker_and_its_files_come_back() {
    let Some(host) = host(false) else { return };
    let mut request = SandboxRequest::new(
        Language::Python,
        "import json, sys\nopen('result.json', 'w').write(json.dumps({'python': sys.version_info[:2]}))\nprint('from the worker')",
    );
    request.limits.wall_time = Duration::from_secs(600);
    let response = host.run_python(request).await;
    assert_eq!(response.status, SandboxStatus::Ok, "{response:#?}");
    assert!(response.stdout.contains("from the worker"), "{response:#?}");
    assert!(
        response
            .files
            .iter()
            .any(|file| file.path == "out/result.json"),
        "{:?}",
        response
            .files
            .iter()
            .map(|file| &file.path)
            .collect::<Vec<_>>()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shell_command_in_a_worker_changes_the_folder() {
    let Some(host) = host(false) else { return };
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("in.txt"), "hello\n").unwrap();
    let output = run(
        &host,
        shell(
            dir.path(),
            "cat in.txt; tr a-z A-Z < in.txt > out.txt; rm in.txt",
            Duration::from_secs(600),
        ),
        None,
    )
    .await;
    assert_eq!(output.exit_code, Some(0), "{output:#?}");
    assert_eq!(output.stdout, "hello\n");
    assert_eq!(
        std::fs::read_to_string(dir.path().join("out.txt")).unwrap(),
        "HELLO\n"
    );
    assert!(!dir.path().join("in.txt").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_program_that_ignores_its_time_limit_is_killed_and_the_next_run_still_works() {
    let Some(host) = host(true) else { return };
    let dir = tempfile::tempdir().unwrap();
    let began = Instant::now();
    let output = run(&host, spin(dir.path(), Duration::from_secs(2)), None).await;
    eprintln!("killed after {:?}: {output:#?}", began.elapsed());
    assert!(output.timed_out, "{output:#?}");
    assert!(output.stderr.contains("killed"), "{output:#?}");

    let output = run(
        &host,
        shell(dir.path(), "echo again", Duration::from_secs(600)),
        None,
    )
    .await;
    assert_eq!(output.exit_code, Some(0), "{output:#?}");
    assert_eq!(output.stdout, "again\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_run_stops_well_before_its_time_limit() {
    let Some(host) = host(true) else { return };
    let dir = tempfile::tempdir().unwrap();
    let wall_time = Duration::from_secs(600);
    let warm = run(&host, shell(dir.path(), "true", wall_time), None).await;
    assert_eq!(warm.exit_code, Some(0), "{warm:#?}");

    let began = Instant::now();
    let output = run(
        &host,
        spin(dir.path(), wall_time),
        Some(Duration::from_secs(3)),
    )
    .await;
    let took = began.elapsed();
    eprintln!("cancelled after {took:?}: {output:#?}");
    assert!(output.cancelled, "{output:#?}");
    assert!(!output.timed_out, "{output:#?}");
    assert!(took < Duration::from_secs(60), "{took:?}");
}
