//! The sandbox on the engine iOS runs (Pulley bytecode, iOS memory reservations), on any host.
//! Needs `SANDBOX_TEST_PULLEY=1` (downloads Python and QuickJS on first use); the scientific test
//! also `SANDBOX_TEST_SCIENTIFIC=1`. Each prints SKIPPED otherwise. Run with `--nocapture` to see
//! the timings.

#![cfg(feature = "execute")]

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use flow_like_catalog_code_interpreter::sandbox::{
    HttpArtifactSource, Language, SandboxConfig, SandboxRequest, SandboxResponse, SandboxRuntime,
    SandboxStatus,
};
use serde_json::json;

fn flag(name: &str) -> bool {
    std::env::var(name).as_deref() == Ok("1")
}

fn data_dir() -> PathBuf {
    std::env::temp_dir().join("flow-sandbox-pulley-tests")
}

fn ios_runtime(scientific: bool) -> Option<Arc<SandboxRuntime>> {
    static RUNTIME: OnceLock<Arc<SandboxRuntime>> = OnceLock::new();
    if !flag("SANDBOX_TEST_PULLEY") || (scientific && !flag("SANDBOX_TEST_SCIENTIFIC")) {
        eprintln!("SKIPPED: set SANDBOX_TEST_PULLEY=1 (and SANDBOX_TEST_SCIENTIFIC=1)");
        return None;
    }
    Some(
        RUNTIME
            .get_or_init(|| {
                let mut config = SandboxConfig::new(data_dir());
                config.platform = "ios";
                config.source = Arc::new(HttpArtifactSource::default());
                Arc::new(SandboxRuntime::new(config))
            })
            .clone(),
    )
}

async fn timed(runtime: &SandboxRuntime, label: &str, request: SandboxRequest) -> SandboxResponse {
    let started = Instant::now();
    let response = runtime.run(request).await;
    eprintln!("[pulley] {label}: {:?}", started.elapsed());
    assert_eq!(
        response.status,
        SandboxStatus::Ok,
        "{label}: {:?} {}",
        response.error,
        response.stderr
    );
    response
}

fn compiled_for_pulley() -> bool {
    std::fs::read_dir(data_dir().join("aot-pulley64").join("modules"))
        .is_ok_and(|mut entries| entries.any(|entry| entry.is_ok()))
}

#[tokio::test(flavor = "multi_thread")]
async fn javascript_runs_on_pulley() {
    let Some(runtime) = ios_runtime(false) else {
        return;
    };
    let mut request = SandboxRequest::new(
        Language::JavaScript,
        "console.log('hi'); outputs.sum = inputs.xs.reduce((a, b) => a + b, 0);",
    );
    request.inputs = json!({"xs": [1, 2, 3]});
    let response = timed(&runtime, "javascript cold", request.clone()).await;
    assert_eq!(response.stdout, "hi\n");
    assert_eq!(response.outputs["sum"], 6);
    timed(&runtime, "javascript warm", request).await;
    assert!(compiled_for_pulley());
}

#[tokio::test(flavor = "multi_thread")]
async fn python_runs_on_pulley() {
    let Some(runtime) = ios_runtime(false) else {
        return;
    };
    let mut request = SandboxRequest::new(
        Language::Python,
        r#"
import json, math
print("hi")
outputs["root"] = math.sqrt(inputs["n"])
with open("result.json", "w") as f:
    json.dump({"primes": [p for p in range(2, 200) if all(p % d for d in range(2, p))]}, f)
"#,
    );
    request.inputs = json!({"n": 49});
    request.limits.wall_time = Duration::from_secs(600);
    let response = timed(&runtime, "python cold", request.clone()).await;
    assert_eq!(response.stdout, "hi\n");
    assert_eq!(response.outputs["root"], 7.0);
    let result = response
        .files
        .iter()
        .find(|file| file.path == "out/result.json")
        .expect("result.json is returned");
    let primes: serde_json::Value = serde_json::from_slice(&result.bytes).unwrap();
    assert_eq!(primes["primes"].as_array().unwrap().len(), 46);
    timed(&runtime, "python warm", request).await;
    assert!(compiled_for_pulley());
}

#[tokio::test(flavor = "multi_thread")]
async fn scientific_python_renders_a_figure_on_pulley() {
    let Some(runtime) = ios_runtime(true) else {
        return;
    };
    let mut request = SandboxRequest::new(
        Language::Python,
        r#"
import numpy as np
import matplotlib
matplotlib.use("Agg")
import matplotlib.pyplot as plt
xs = np.linspace(0, 10, 200)
outputs["mean"] = round(float(np.mean(np.sin(xs) ** 2)), 3)
plt.plot(xs, np.sin(xs))
plt.savefig("plot.png")
"#,
    );
    request.packages = vec!["numpy".to_string(), "matplotlib".to_string()];
    request.limits.wall_time = Duration::from_secs(900);
    let response = timed(&runtime, "scientific cold", request.clone()).await;
    assert!(response.outputs["mean"].as_f64().is_some());
    let png = response
        .files
        .iter()
        .find(|file| file.path == "out/plot.png")
        .expect("plot.png is returned");
    assert!(png.bytes.starts_with(b"\x89PNG"));
    timed(&runtime, "scientific warm", request).await;
}
