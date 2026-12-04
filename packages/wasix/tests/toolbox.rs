use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use flow_like_wasix::{
    CommandRun, Mount, PinnedPackage, Toolbox, WasixOutput, engine, run_command,
};
use virtual_fs::FileSystem;

const PACKAGES: [(&str, &str, &str); 3] = [
    ("python/python", "3.13.20", "python.webc"),
    ("wasmer/bash", "1.0.25", "bash.webc"),
    ("wasmer/coreutils", "1.0.27", "coreutils.webc"),
];

fn package_files() -> Option<Vec<PinnedPackage>> {
    let dir = PathBuf::from(std::env::var_os("FLOW_LIKE_WASIX_WEBC_DIR")?);
    Some(
        PACKAGES
            .iter()
            .map(|(name, version, file)| PinnedPackage {
                name: (*name).to_string(),
                version: (*version).to_string(),
                path: dir.join(file),
            })
            .collect(),
    )
}

fn stdout(output: &WasixOutput) -> String {
    assert!(
        output.result.is_ok(),
        "{:?}\nstderr: {}",
        output.result,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

fn timed(label: &str, toolbox: &Toolbox, run: CommandRun<'_>) -> WasixOutput {
    let started = Instant::now();
    let output = run_command(toolbox, run).unwrap();
    eprintln!("{label}: {:?}", started.elapsed());
    output
}

fn bash(script: &str, mounts: Vec<Mount>) -> CommandRun<'_> {
    CommandRun {
        command: "bash",
        args: vec!["-c".into(), script.into()],
        env: Vec::new(),
        stdin: Vec::new(),
        mounts,
    }
}

fn load(files: &[PinnedPackage]) -> (tokio::runtime::Runtime, Toolbox) {
    let tokio = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let started = Instant::now();
    let toolbox = tokio
        .block_on(Toolbox::load(engine(), tokio.handle().clone(), files))
        .unwrap();
    eprintln!("load packages: {:?}", started.elapsed());
    (tokio, toolbox)
}

fn python(code: &str, env: Vec<(String, String)>, mounts: Vec<Mount>) -> CommandRun<'static> {
    CommandRun {
        command: "python",
        args: vec!["-c".into(), code.into()],
        env,
        stdin: Vec::new(),
        mounts,
    }
}

/// Needs `FLOW_LIKE_WASIX_SITE_DIR`: WASIX wheels for numpy and pandas (with python-dateutil,
/// six, pytz and tzdata) unpacked into one directory. The index builds its modules as
/// `*.cpython-313-wasm32-wasi-threads.so`, but `python/python` 3.13.20 only imports
/// `*.cpython-313-wasm32-wasi.so`, so the unpacked modules must be renamed to that suffix.
#[test]
fn numpy_and_pandas_load_through_dlopen() {
    let (Some(files), Some(site)) = (
        package_files(),
        std::env::var_os("FLOW_LIKE_WASIX_SITE_DIR"),
    ) else {
        eprintln!("FLOW_LIKE_WASIX_WEBC_DIR or FLOW_LIKE_WASIX_SITE_DIR is not set; skipping");
        return;
    };
    let (tokio, toolbox) = load(&files);
    let _entered = tokio.enter();
    let site: Arc<dyn FileSystem + Send + Sync> =
        Arc::new(virtual_fs::host_fs::FileSystem::new(tokio.handle().clone(), site).unwrap());
    let env = || vec![("PYTHONPATH".to_string(), "/site".to_string())];
    let code = "import numpy, pandas; print(numpy.__version__, pandas.__version__, int(pandas.DataFrame({'a': numpy.arange(4)}).a.sum()))";

    let cold = timed(
        "import numpy + pandas cold",
        &toolbox,
        python(code, env(), vec![("/site".into(), site.clone())]),
    );
    assert_eq!(stdout(&cold), "2.2.6 2.3.2 6");
    let warm = timed(
        "import numpy + pandas warm",
        &toolbox,
        python(code, env(), vec![("/site".into(), site)]),
    );
    assert_eq!(stdout(&warm), "2.2.6 2.3.2 6");
}

#[test]
fn python_bash_and_coreutils_run_offline() {
    let Some(files) = package_files() else {
        eprintln!("FLOW_LIKE_WASIX_WEBC_DIR is not set; skipping");
        return;
    };
    let (tokio, toolbox) = load(&files);
    let _entered = tokio.enter();

    let version = timed(
        "python cold",
        &toolbox,
        python(
            "import sys; print(sys.version_info[:2])",
            Vec::new(),
            Vec::new(),
        ),
    );
    assert_eq!(stdout(&version), "(3, 13)");

    let warm = timed(
        "python warm",
        &toolbox,
        python("print(6 * 7)", Vec::new(), Vec::new()),
    );
    assert_eq!(stdout(&warm), "42");

    let piped = timed(
        "bash pipeline",
        &toolbox,
        bash("echo hello wasix | tr a-z A-Z", Vec::new()),
    );
    assert_eq!(stdout(&piped), "HELLO WASIX");

    let spawned = timed(
        "bash spawns python",
        &toolbox,
        bash("python -c 'print(6 * 7)' | wc -l", Vec::new()),
    );
    assert_eq!(stdout(&spawned), "1");

    let workspace: Arc<dyn FileSystem + Send + Sync> =
        Arc::new(virtual_fs::mem_fs::FileSystem::default());
    let written = timed(
        "write workspace",
        &toolbox,
        bash(
            "echo kept > /workspace/note.txt && ls /workspace",
            vec![("/workspace".into(), workspace.clone())],
        ),
    );
    assert_eq!(stdout(&written), "note.txt");
    let read_back = timed(
        "python reads workspace",
        &toolbox,
        python(
            "print(open('/workspace/note.txt').read().strip())",
            Vec::new(),
            vec![("/workspace".into(), workspace)],
        ),
    );
    assert_eq!(stdout(&read_back), "kept");
}
