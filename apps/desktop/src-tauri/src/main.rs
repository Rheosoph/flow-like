// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
// Futures that run flows (e.g. the workflow benchmark batch) reach the runtime's storage
// readers, whose auto-trait proofs exceed rustc's default 128-step budget depending on
// type-check order.
#![recursion_limit = "256"]

// Compile the shared application implementation into the desktop executable
// directly. The package library is reserved for Tauri's mobile entry point, so
// its required `staticlib`/`cdylib` outputs remain tiny on host builds.
include!("application.rs");

#[cfg(not(any(all(target_os = "macos", target_arch = "aarch64"), target_os = "ios")))]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() {
    #[cfg(all(
        any(target_os = "macos", windows, target_os = "linux"),
        not(all(windows, target_arch = "aarch64"))
    ))]
    serve_sandbox_worker();
    #[cfg(unix)]
    raise_open_file_limit();
    #[cfg(target_os = "linux")]
    remove_webkit_adaptive_streaming_overrides();
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.iter().any(|arg| {
        arg == "--flowpilot-workflow-benchmark"
            || arg
                .to_str()
                .is_some_and(|arg| arg.starts_with("--flowpilot-workflow-benchmark="))
    }) {
        #[cfg(all(debug_assertions, desktop))]
        std::process::exit(functions::ai::copilot::run_workflow_benchmark_cli(args));
        #[cfg(not(all(debug_assertions, desktop)))]
        {
            eprintln!("Workflow benchmark CLI requires a development build.");
            std::process::exit(2);
        }
    }
    run()
}

/// Started as a sandbox worker, serves and exits; otherwise lets this app's sandbox runs use
/// workers of this executable.
#[cfg(all(
    any(target_os = "macos", windows, target_os = "linux"),
    not(all(windows, target_arch = "aarch64"))
))]
fn serve_sandbox_worker() {
    use flow_like_bot_tools::shell::wasix_worker;
    if let Some(data_dir) = wasix_worker::requested() {
        std::process::exit(wasix_worker::serve_blocking(data_dir));
    }
    if let Err(error) = wasix_worker::enable() {
        eprintln!("Sandbox runs stay in the app process: {error}");
    }
}

/// Apps started from Finder inherit launchd's soft limit of 256 open files
/// (Linux desktops: 1024). Lance datasets, the IndexedDB SQLite files,
/// sockets and logs share that budget, and running out surfaces as
/// `Too many open files (os error 24)` from whichever open comes next.
/// 10240 is macOS's `OPEN_MAX`, the highest soft limit `setrlimit` accepts there.
#[cfg(unix)]
fn raise_open_file_limit() {
    use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
    const TARGET: u64 = 10_240;
    let limit = getrlimit(Resource::Nofile);
    let target = limit.maximum.map_or(TARGET, |max| max.min(TARGET));
    if limit.current.is_none_or(|current| current >= target) {
        return;
    }
    let raised = Rlimit {
        current: Some(target),
        maximum: limit.maximum,
    };
    if let Err(e) = setrlimit(Resource::Nofile, raised) {
        eprintln!(
            "Could not raise the open file limit from {:?} to {target}: {e}",
            limit.current
        );
    }
}

/// WebKitGTK's GStreamer HLS and DASH demuxers fetch playlists and segments
/// outside WebKit's loader, and so outside the widget document CSP; these
/// variables would promote them. Runs before any thread starts, so mutating
/// the environment cannot race a reader.
#[cfg(target_os = "linux")]
fn remove_webkit_adaptive_streaming_overrides() {
    for name in [
        "WEBKIT_GST_ENABLE_HLS_SUPPORT",
        "WEBKIT_GST_ENABLE_DASH_SUPPORT",
    ] {
        unsafe { std::env::remove_var(name) };
    }
}
