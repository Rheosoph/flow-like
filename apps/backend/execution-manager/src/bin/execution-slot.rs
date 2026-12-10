use execution_manager::kubernetes::{launch, slot};

/// The launcher forks into new namespaces, so it must run before any thread.
fn main() {
    let arguments: Vec<String> = std::env::args().collect();
    if arguments.get(1).map(String::as_str) == Some(launch::ARGUMENT) {
        if let (Some(directory), Some(tmp_mb)) = (
            arguments.get(2),
            arguments.get(3).and_then(|value| value.parse().ok()),
        ) {
            let _ = launch::launch(directory, tmp_mb);
        }
        std::process::exit(launch::stage::SETUP);
    }
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();
    let supervised = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|_| ())
        .and_then(|runtime| runtime.block_on(slot::main()).map_err(|_| ()));
    if supervised.is_err() {
        eprintln!("Execution slot failed; inspect manager and Pod status");
        std::process::exit(1);
    }
}
