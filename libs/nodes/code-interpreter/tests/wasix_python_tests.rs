//! `code_run` Python on the WASIX sandbox, end to end. Needs `FLOW_LIKE_WASIX_WEBC_DIR`
//! (`python.webc`, `bash.webc`, `coreutils.webc`) and `FLOW_LIKE_WASIX_WHEEL_DIR` (the wheels
//! pinned in `PYTHON_LAYER`, e.g. from `tools/wasix-layer/pin.py --wheels <dir>`), and skips
//! without them. Nothing is downloaded: the host's artifact source reads those directories.

#![cfg(feature = "wasix")]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use async_trait::async_trait;
use flow_like_catalog_code_interpreter::sandbox::wasix::WasixHost;
use flow_like_catalog_code_interpreter::sandbox::{
    ArtifactSource, Language, SandboxFile, SandboxRequest, SandboxResponse, SandboxStatus,
};
use serde_json::json;

struct LocalDirs(Vec<PathBuf>);

#[async_trait]
impl ArtifactSource for LocalDirs {
    async fn fetch(&self, url: &str, _max_bytes: u64) -> Result<Vec<u8>> {
        let name = url
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .replace("%2B", "+");
        let path = self
            .0
            .iter()
            .map(|dir| dir.join(&name))
            .find(|path| path.exists())
            .with_context(|| format!("{name} is in none of the test directories"))?;
        Ok(tokio::fs::read(path).await?)
    }
}

fn host(data: &std::path::Path) -> Option<WasixHost> {
    let (Some(webc), Some(wheels)) = (
        std::env::var_os("FLOW_LIKE_WASIX_WEBC_DIR"),
        std::env::var_os("FLOW_LIKE_WASIX_WHEEL_DIR"),
    ) else {
        eprintln!("FLOW_LIKE_WASIX_WEBC_DIR or FLOW_LIKE_WASIX_WHEEL_DIR is not set; skipping");
        return None;
    };
    let source = LocalDirs(vec![webc.into(), wheels.into()]);
    Some(WasixHost::with_source(data, Arc::new(source)))
}

fn python(code: &str) -> SandboxRequest {
    let mut request = SandboxRequest::new(Language::Python, code);
    request.limits.wall_time = Duration::from_secs(600);
    request
}

async fn run(host: &WasixHost, label: &str, request: SandboxRequest) -> SandboxResponse {
    let started = Instant::now();
    let response = host.run_python(request).await;
    eprintln!("{label}: {:?}", started.elapsed());
    response
}

fn dir_bytes(dir: &std::path::Path) -> u64 {
    let mut bytes = 0;
    let mut pending = vec![dir.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            match entry.metadata() {
                Ok(metadata) if metadata.is_dir() => pending.push(entry.path()),
                Ok(metadata) => bytes += metadata.len(),
                Err(_) => {}
            }
        }
    }
    bytes
}

fn file<'a>(response: &'a SandboxResponse, path: &str) -> Option<&'a str> {
    response
        .files
        .iter()
        .find(|file| file.path == path)
        .and_then(|file| std::str::from_utf8(&file.bytes).ok())
}

#[tokio::test(flavor = "multi_thread")]
async fn pandas_reads_an_input_and_writes_an_output_beside_a_bash_subprocess() {
    let data = tempfile::tempdir().unwrap();
    let Some(host) = host(data.path()) else {
        return;
    };
    assert!(host.python_layer_download_bytes() > 0);

    let mut request = python(
        r#"
import subprocess
import pandas as pd
sales = pd.read_csv("/flow/in/sales.csv")
totals = sales.groupby("region").amount.sum()
totals.to_csv("totals.csv")
with open("/flow/in/note.txt", "a") as note:
    note.write(" checked")
outputs["north"] = int(totals["north"])
outputs["region"] = inputs["region"]
print(subprocess.run(["bash", "-c", "echo from bash"], capture_output=True, text=True).stdout.strip())
"#,
    );
    request.inputs = json!({ "region": "north" });
    request.packages = vec!["pandas".to_string()];
    request.files = vec![
        SandboxFile::new("sales.csv", "region,amount\nnorth,3\nsouth,4\nnorth,5\n"),
        SandboxFile::new("note.txt", "draft"),
        SandboxFile::new("same.txt", "unchanged"),
    ];
    let response = run(&host, "pandas cold", request).await;
    assert_eq!(
        response.status,
        SandboxStatus::Ok,
        "{:?}\n{}",
        response.error,
        response.stderr
    );
    assert_eq!(response.outputs, json!({ "north": 8, "region": "north" }));
    assert_eq!(response.stdout.trim(), "from bash");
    assert_eq!(
        file(&response, "out/totals.csv"),
        Some("region,amount\nnorth,8\nsouth,4\n")
    );
    assert_eq!(file(&response, "in/note.txt"), Some("draft checked"));
    assert_eq!(file(&response, "in/same.txt"), None);
    assert_eq!(host.python_layer_download_bytes(), 0);

    let warm = run(
        &host,
        "pandas warm",
        python("import pandas; print(pandas.__version__)"),
    )
    .await;
    assert_eq!(warm.status, SandboxStatus::Ok, "{:?}", warm.error);
}

#[tokio::test(flavor = "multi_thread")]
async fn failures_come_back_as_statuses() {
    let data = tempfile::tempdir().unwrap();
    let Some(host) = host(data.path()) else {
        return;
    };

    let raised = run(&host, "exception", python("print('before')\n1 / 0")).await;
    assert_eq!(raised.status, SandboxStatus::Error);
    assert!(
        raised
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("ZeroDivisionError"),
        "{raised:?}"
    );
    assert_eq!(raised.stdout.trim(), "before");

    let mut unknown = python("print(1)");
    unknown.packages = vec!["torch".to_string()];
    let unknown = run(&host, "unknown package", unknown).await;
    assert_eq!(unknown.status, SandboxStatus::Error);
    assert!(
        unknown
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("'torch' is not available")
    );

    let mut spinning = python("while True: pass");
    spinning.limits.wall_time = Duration::from_secs(3);
    let spun = run(&host, "busy loop", spinning).await;
    assert_eq!(spun.status, SandboxStatus::Timeout, "{spun:?}");

    let offline = run(
        &host,
        "no network",
        python(
            "import socket\ntry:\n    socket.create_connection(('example.com', 80), timeout=5)\n    print('connected')\nexcept OSError:\n    print('refused')",
        ),
    )
    .await;
    assert_eq!(offline.stdout.trim(), "refused", "{offline:?}");
}

/// Current-thread, like the Lambda executor that prepares its image with this.
#[tokio::test]
async fn a_prepared_directory_serves_a_host_that_downloads_nothing_and_writes_no_modules() {
    let prebuilt = tempfile::tempdir().unwrap();
    let Some(baking) = host(prebuilt.path()) else {
        return;
    };
    let started = Instant::now();
    let prepared = baking.prepare().await.unwrap();
    eprintln!("prepare: {prepared:?} in {:?}", started.elapsed());
    for part in ["artifacts", "wasix-python-layer", "wasix-modules"] {
        eprintln!(
            "{part}: {} MB",
            dir_bytes(&prebuilt.path().join(part)) / 1_000_000
        );
    }
    assert!(prepared.modules > 3, "{prepared:?}");
    drop(baking);

    let data = tempfile::tempdir().unwrap();
    let offline = WasixHost::with_source(data.path(), Arc::new(LocalDirs(Vec::new())))
        .with_prebuilt(prebuilt.path());
    assert_eq!(offline.download_bytes(), 0);
    assert_eq!(offline.python_layer_download_bytes(), 0);

    let mut core = python(
        r#"
import numpy as np, pandas as pd, PIL.Image
outputs["sum"] = int(pd.Series(np.arange(5)).sum())
"#,
    );
    core.packages = vec!["pandas".to_string()];
    let core = run(&offline, "prepared core", core).await;
    assert_eq!(
        core.status,
        SandboxStatus::Ok,
        "{:?}\n{}",
        core.error,
        core.stderr
    );
    assert_eq!(core.outputs, json!({ "sum": 10 }));

    let mut rest = python(
        r#"
import numpy as np, sklearn.linear_model
x = np.arange(10.0)
fit = sklearn.linear_model.LinearRegression().fit(x.reshape(-1, 1), 2 * x + 1)
outputs["slope"] = round(float(fit.coef_[0]), 3)
"#,
    );
    rest.packages = vec!["scikit-learn".to_string()];
    let rest = run(&offline, "scipy and scikit-learn compiled in memory", rest).await;
    assert_eq!(
        rest.status,
        SandboxStatus::Ok,
        "{:?}\n{}",
        rest.error,
        rest.stderr
    );
    assert_eq!(rest.outputs, json!({ "slope": 2.0 }));
    assert!(
        !data.path().join("wasix-modules").exists(),
        "a host with a prepared directory wrote compiled modules"
    );
}
