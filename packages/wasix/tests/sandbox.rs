//! Real-package tests. They need `FLOW_LIKE_WASIX_WEBC_DIR` with `python.webc` (python/python
//! 3.13.20), `bash.webc` (wasmer/bash 1.0.25) and `coreutils.webc` (wasmer/coreutils 1.0.27),
//! and skip without it.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use flow_like_wasix::workspace::{CopyLimits, load_dir, store_dir};
use flow_like_wasix::{
    FsBudget, Layer, Mount, PinnedPackage, Sandbox, SandboxConfig, SandboxOutput, SandboxRun,
};

const PACKAGES: [(&str, &str, &str); 3] = [
    ("python/python", "3.13.20", "python.webc"),
    ("wasmer/bash", "1.0.25", "bash.webc"),
    ("wasmer/coreutils", "1.0.27", "coreutils.webc"),
];

const FS_BUDGET: usize = 32 * 1024 * 1024;

const COPY: CopyLimits = CopyLimits {
    max_files: 100,
    max_file_bytes: 1024 * 1024,
    max_total_bytes: 8 * 1024 * 1024,
};

fn pinned() -> Option<Vec<PinnedPackage>> {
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

async fn sandbox(memory_bytes: usize) -> Option<Sandbox> {
    load(SandboxConfig {
        memory_bytes,
        cache_dir: None,
        prebuilt_cache_dir: None,
    })
    .await
}

async fn load(config: SandboxConfig) -> Option<Sandbox> {
    let Some(pinned) = pinned() else {
        eprintln!("FLOW_LIKE_WASIX_WEBC_DIR is not set; skipping");
        return None;
    };
    Some(Sandbox::load(&pinned, config).await.unwrap())
}

fn command(command: &str, args: &[&str]) -> SandboxRun {
    SandboxRun {
        command: command.into(),
        args: args.iter().map(|arg| arg.to_string()).collect(),
        env: Vec::new(),
        cwd: None,
        stdin: Vec::new(),
        mounts: Vec::new(),
        egress: None,
        wall_time: Duration::from_secs(60),
        output_bytes: 64 * 1024,
        fs_budget: FsBudget::shared(FS_BUDGET),
    }
}

async fn run(sandbox: &Sandbox, label: &str, run: SandboxRun) -> SandboxOutput {
    let output = sandbox.run(run, &|| false).await;
    eprintln!("{label}: {:?}", output.duration);
    output
}

fn stdout(output: &SandboxOutput) -> String {
    assert_eq!(
        output.exit_code,
        Some(0),
        "{:?}\nstderr: {}",
        output.error,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn python_bash_and_coreutils_run_with_a_workspace() {
    let Some(sandbox) = sandbox(1024 * 1024 * 1024).await else {
        return;
    };
    assert!(sandbox.provides("python") && sandbox.provides("bash") && sandbox.provides("tr"));

    let version = run(
        &sandbox,
        "python cold",
        command("python", &["-c", "import sys; print(sys.version_info[:2])"]),
    )
    .await;
    assert_eq!(stdout(&version), "(3, 13)");

    let piped = run(
        &sandbox,
        "bash pipeline",
        command("bash", &["-c", "echo hello wasix | tr a-z A-Z"]),
    )
    .await;
    assert_eq!(stdout(&piped), "HELLO WASIX");

    let spawned = run(
        &sandbox,
        "bash spawns python",
        command("bash", &["-c", "python -c 'print(6 * 7)'"]),
    )
    .await;
    assert_eq!(stdout(&spawned), "42");

    let host = tempfile::tempdir().unwrap();
    std::fs::write(host.path().join("in.txt"), "three\none\ntwo\n").unwrap();
    std::fs::write(host.path().join("gone.txt"), "delete me").unwrap();
    std::fs::create_dir(host.path().join("out")).unwrap();
    let budget = FsBudget::shared(FS_BUDGET);
    let workspace = load_dir(host.path(), COPY, &budget).await.unwrap();
    let mount: Mount = ("/workspace".into(), workspace.clone());
    let mut sorting = command(
        "bash",
        &["-c", "sort in.txt > out/sorted.txt && rm gone.txt && pwd"],
    );
    sorting.cwd = Some("/workspace".into());
    sorting.mounts = vec![mount];
    sorting.fs_budget = budget;
    let sorted = run(&sandbox, "sort in the workspace", sorting).await;
    assert_eq!(stdout(&sorted), "/workspace");
    store_dir(&*workspace, host.path(), COPY).await.unwrap();
    assert_eq!(
        std::fs::read_to_string(host.path().join("out/sorted.txt")).unwrap(),
        "one\nthree\ntwo\n"
    );
    assert!(!host.path().join("gone.txt").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_host_starts_from_modules_another_host_compiled_without_compiling() {
    let memory_bytes = 1024 * 1024 * 1024;
    let script = || {
        command(
            "bash",
            &["-c", "echo hi | tr a-z A-Z; python -c 'print(6 * 7)'"],
        )
    };
    let baked = tempfile::tempdir().unwrap();
    let Some(baking) = load(SandboxConfig {
        memory_bytes,
        cache_dir: Some(baked.path().to_path_buf()),
        prebuilt_cache_dir: None,
    })
    .await
    else {
        return;
    };
    let compiled = run(&baking, "bash, coreutils and python compiled", script()).await;
    assert_eq!(stdout(&compiled), "HI\n42");
    drop(baking);

    let own = tempfile::tempdir().unwrap();
    let host = load(SandboxConfig {
        memory_bytes,
        cache_dir: Some(own.path().to_path_buf()),
        prebuilt_cache_dir: Some(baked.path().to_path_buf()),
    })
    .await
    .unwrap();
    let prebuilt = run(&host, "bash, coreutils and python prebuilt", script()).await;
    assert_eq!(stdout(&prebuilt), "HI\n42");
    assert_eq!(
        std::fs::read_dir(own.path()).unwrap().count(),
        0,
        "a module was compiled although it was prebuilt"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_busy_loop_is_stopped_at_the_wall_time() {
    let Some(sandbox) = sandbox(512 * 1024 * 1024).await else {
        return;
    };
    let warm = run(&sandbox, "warm", command("python", &["-c", "pass"])).await;
    assert_eq!(warm.exit_code, Some(0), "{:?}", warm.error);

    let mut spinning = command("python", &["-c", "while True: pass"]);
    spinning.wall_time = Duration::from_secs(2);
    let started = Instant::now();
    let output = run(&sandbox, "busy loop", spinning).await;
    assert!(output.timed_out, "{output:?}");
    assert!(
        started.elapsed() < Duration::from_secs(8),
        "{:?}",
        started.elapsed()
    );

    let after = run(
        &sandbox,
        "next run",
        command("python", &["-c", "print('ok')"]),
    )
    .await;
    assert_eq!(stdout(&after), "ok");
}

#[tokio::test(flavor = "multi_thread")]
async fn cancelling_stops_a_sleeping_program() {
    let Some(sandbox) = sandbox(512 * 1024 * 1024).await else {
        return;
    };
    let compiled = run(
        &sandbox,
        "python compiled",
        command("python", &["-c", "pass"]),
    )
    .await;
    assert_eq!(stdout(&compiled), "");
    let started = Instant::now();
    let output = sandbox
        .run(
            command("python", &["-c", "import time; time.sleep(60)"]),
            &|| started.elapsed() > Duration::from_secs(1),
        )
        .await;
    assert!(output.cancelled, "{output:?}");
    assert!(
        started.elapsed() < Duration::from_secs(8),
        "{:?}",
        started.elapsed()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn memory_beyond_the_cap_fails() {
    let Some(sandbox) = sandbox(256 * 1024 * 1024).await else {
        return;
    };
    let output = run(
        &sandbox,
        "allocate 600 MiB",
        command(
            "python",
            &["-c", "b = bytearray(600 * 1024 * 1024); print(len(b))"],
        ),
    )
    .await;
    assert_ne!(output.exit_code, Some(0), "{output:?}");
    assert!(!String::from_utf8_lossy(&output.stdout).contains("629145600"));
}

#[tokio::test(flavor = "multi_thread")]
async fn output_beyond_the_cap_is_counted_not_kept() {
    let Some(sandbox) = sandbox(512 * 1024 * 1024).await else {
        return;
    };
    let mut loud = command("python", &["-c", "print('x' * 200000)"]);
    loud.output_bytes = 1000;
    let output = run(&sandbox, "loud", loud).await;
    assert_eq!(output.exit_code, Some(0), "{:?}", output.error);
    assert!(output.stdout.len() <= 1000, "{}", output.stdout.len());
    assert!(output.stdout_omitted > 190_000, "{}", output.stdout_omitted);
}

#[tokio::test(flavor = "multi_thread")]
async fn without_egress_sockets_fail() {
    let Some(sandbox) = sandbox(512 * 1024 * 1024).await else {
        return;
    };
    let output = run(
        &sandbox,
        "connect without egress",
        command(
            "python",
            &[
                "-c",
                "import socket\ntry:\n    socket.create_connection(('example.com', 80), timeout=5)\n    print('connected')\nexcept OSError as error:\n    print('refused', type(error).__name__)",
            ],
        ),
    )
    .await;
    assert!(stdout(&output).starts_with("refused"), "{output:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn files_beyond_the_budget_fail_in_tmp_and_in_a_mount() {
    let Some(sandbox) = sandbox(512 * 1024 * 1024).await else {
        return;
    };
    let host = tempfile::tempdir().unwrap();
    let budget = FsBudget::shared(FS_BUDGET);
    let workspace = load_dir(host.path(), COPY, &budget).await.unwrap();
    let code = r#"
import os
def fill(path, mib):
    try:
        with open(path, "wb") as f:
            for _ in range(mib):
                f.write(b"x" * (1024 * 1024))
        print("written", path)
    except OSError:
        os.remove(path)
        print("refused", path)
fill("/tmp/big.bin", 48)
fill("/workspace/big.bin", 48)
fill("/tmp/small.bin", 4)
"#;
    let mut writes = command("python", &["-c", code]);
    writes.mounts = vec![("/workspace".into(), workspace)];
    writes.fs_budget = budget;
    let output = run(&sandbox, "write past the budget", writes).await;
    assert_eq!(
        stdout(&output),
        "refused /tmp/big.bin\nrefused /workspace/big.bin\nwritten /tmp/small.bin"
    );
}

/// Needs `FLOW_LIKE_WASIX_SITE_DIR`: the Python library layer (the wheels pinned in
/// `code-interpreter`'s `PYTHON_LAYER`) unpacked into one directory.
#[tokio::test(flavor = "multi_thread")]
async fn the_python_layer_imports_and_runs_every_library() {
    let Some(site) = std::env::var_os("FLOW_LIKE_WASIX_SITE_DIR") else {
        eprintln!("FLOW_LIKE_WASIX_SITE_DIR is not set; skipping");
        return;
    };
    let Some(sandbox) = sandbox(1024 * 1024 * 1024).await else {
        return;
    };
    let started = Instant::now();
    let layer = Layer::open(std::path::Path::new(&site)).unwrap();
    eprintln!(
        "layer open: {} files, {} MB in {:?}",
        layer.file_count(),
        layer.bytes() / 1_000_000,
        started.elapsed()
    );
    let code = r#"
import io
import numpy as np, pandas as pd, scipy.stats, sklearn.linear_model, statsmodels.api as sm
import matplotlib
matplotlib.use("Agg")
import matplotlib.pyplot as plt, seaborn, PIL.Image, sympy, networkx, openpyxl, lxml.etree, bs4, yaml, jinja2
x = np.arange(10.0)
y = 2 * x + 1
fit = sklearn.linear_model.LinearRegression().fit(x.reshape(-1, 1), y)
ols = sm.OLS(y, sm.add_constant(x)).fit()
fig, ax = plt.subplots()
seaborn.lineplot(x=x, y=y, ax=ax)
png = io.BytesIO()
fig.savefig(png, format="png")
image = PIL.Image.open(io.BytesIO(png.getvalue()))
book = openpyxl.Workbook()
book.active["A1"] = 7
print(
    pd.DataFrame({"y": y}).y.sum(),
    round(float(scipy.stats.pearsonr(x, y)[0]), 3),
    round(float(fit.coef_[0]), 3),
    round(float(ols.params[1]), 3),
    image.format,
    sympy.diff(sympy.Symbol("t") ** 2),
    networkx.path_graph(4).number_of_edges(),
    book.active["A1"].value,
    lxml.etree.fromstring("<a><b/></a>")[0].tag,
    bs4.BeautifulSoup("<p>hi</p>", "html.parser").p.text,
    yaml.safe_load("a: 1")["a"],
    jinja2.Template("{{ n }}").render(n=5),
)
"#;
    for label in ["every library cold", "every library warm"] {
        let tree = Instant::now();
        let budget = FsBudget::shared(FS_BUDGET);
        let site = layer.filesystem(&budget).unwrap();
        eprintln!("layer tree: {:?}", tree.elapsed());
        let mut imports = command("python", &["-c", code]);
        imports.env = vec![
            ("PYTHONPATH".into(), "/opt/python/site-packages".into()),
            ("MPLCONFIGDIR".into(), "/tmp/matplotlib".into()),
        ];
        imports.mounts = vec![("/opt/python/site-packages".into(), site)];
        imports.fs_budget = budget;
        imports.wall_time = Duration::from_secs(1200);
        let output = run(&sandbox, label, imports).await;
        assert_eq!(stdout(&output), "100.0 1.0 2.0 2.0 PNG 2*t 3 7 b hi 1 5");
    }
}
