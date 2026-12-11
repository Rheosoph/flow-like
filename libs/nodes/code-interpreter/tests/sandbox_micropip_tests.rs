//! micropip against the real package index: the `packages` input and `await micropip.install`
//! in code, on the plain WASI Python, the scientific build and the legacy Python node.
//!
//! Needs `SANDBOX_TEST_PYPI=1` and `SANDBOX_TEST_DOWNLOAD=1` (network: pypi.org and
//! files.pythonhosted.org); the scientific ones also `SANDBOX_TEST_SCIENTIFIC=1`, the WASIX
//! one (`--features wasix`, python-registry.wasix.org too) `SANDBOX_TEST_WASIX=1`. Each prints
//! SKIPPED otherwise.

#![cfg(feature = "execute")]

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use flow_like_catalog_code_interpreter::pyodide::runtime::{
    ExecutionRequest, PyodideRuntime, RuntimeConfig,
};
use flow_like_catalog_code_interpreter::sandbox::{
    HttpArtifactSource, Language, SandboxConfig, SandboxRequest, SandboxResponse, SandboxRuntime,
    SandboxStatus,
};
use serde_json::json;

fn flag(name: &str) -> bool {
    std::env::var(name).as_deref() == Ok("1")
}

fn cache_dir() -> PathBuf {
    std::env::temp_dir().join("flow-sandbox-tests")
}

fn runtime(scientific: bool) -> Option<Arc<SandboxRuntime>> {
    static RUNTIME: OnceLock<Arc<SandboxRuntime>> = OnceLock::new();
    let enabled = flag("SANDBOX_TEST_PYPI")
        && flag("SANDBOX_TEST_DOWNLOAD")
        && (!scientific || flag("SANDBOX_TEST_SCIENTIFIC"));
    if !enabled {
        eprintln!(
            "SKIPPED: set SANDBOX_TEST_PYPI=1 SANDBOX_TEST_DOWNLOAD=1 (and SANDBOX_TEST_SCIENTIFIC=1)"
        );
        return None;
    }
    Some(
        RUNTIME
            .get_or_init(|| {
                let mut config = SandboxConfig::new(cache_dir());
                config.source = Arc::new(HttpArtifactSource::default());
                config.max_concurrent_runs = 4;
                Arc::new(SandboxRuntime::new(config))
            })
            .clone(),
    )
}

fn python(packages: &[&str], code: &str) -> SandboxRequest {
    let mut request = SandboxRequest::new(Language::Python, code);
    request.packages = packages.iter().map(|p| p.to_string()).collect();
    request.limits.wall_time = Duration::from_secs(240);
    request
}

fn assert_ok(response: &SandboxResponse) {
    assert_eq!(
        response.status,
        SandboxStatus::Ok,
        "error: {:?}\nstderr: {}",
        response.error,
        response.stderr
    );
}

mod plain {
    use super::*;

    #[tokio::test]
    async fn top_level_await_installs_a_package_and_its_dependencies() {
        let Some(runtime) = runtime(false) else {
            return;
        };
        let response = runtime
            .run(python(
                &[],
                r#"
import micropip
await micropip.install("python-slugify")
from slugify import slugify
import text_unidecode
outputs["slug"] = slugify("Grüße aus Köln")
installed = micropip.list()
outputs["sources"] = {name: installed[name]["source"] for name in ("python-slugify", "text-unidecode", "packaging")}
"#,
            ))
            .await;
        assert_ok(&response);
        assert_eq!(response.outputs["slug"], "grusse-aus-koln");
        assert_eq!(
            response.outputs["sources"],
            json!({"python-slugify": "micropip", "text-unidecode": "micropip", "packaging": "micropip"})
        );
        assert!(
            response
                .stderr
                .contains("micropip: installed python-slugify"),
            "{}",
            response.stderr
        );
    }

    #[tokio::test]
    async fn install_works_without_await_and_asyncio_sleep_can_be_awaited() {
        let Some(runtime) = runtime(false) else {
            return;
        };
        let response = runtime
            .run(python(
                &[],
                r#"
import asyncio, micropip
micropip.install(["humanize"])
import humanize
await asyncio.sleep(0.01)
outputs["n"] = humanize.intcomma(1234567)
"#,
            ))
            .await;
        assert_ok(&response);
        assert_eq!(response.outputs["n"], "1,234,567");
    }

    #[tokio::test]
    async fn top_level_await_without_micropip_runs_asyncio_code() {
        let Some(runtime) = runtime(false) else {
            return;
        };
        let response = runtime
            .run(python(
                &[],
                r#"
import asyncio
async def double(x):
    await asyncio.sleep(0)
    return 2 * x
outputs["xs"] = await asyncio.gather(double(1), double(2))
"#,
            ))
            .await;
        assert_ok(&response);
        assert_eq!(response.outputs["xs"], json!([2, 4]));
    }

    #[tokio::test]
    async fn a_native_only_package_explains_that_only_pure_python_installs() {
        let Some(runtime) = runtime(false) else {
            return;
        };
        let response = runtime
            .run(python(
                &[],
                "import micropip\nawait micropip.install('shapely')",
            ))
            .await;
        assert_eq!(response.status, SandboxStatus::Error);
        let error = response.error.unwrap_or_default();
        assert!(
            error.contains("Can't find a pure Python 3 wheel for 'shapely'"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn only_the_configured_indexes_are_reachable() {
        let Some(runtime) = runtime(false) else {
            return;
        };
        let response = runtime
            .run(python(
                &[],
                r#"
import micropip
try:
    await micropip.install("humanize", index_urls="https://example.com/simple")
except ValueError as e:
    outputs["index"] = str(e)
try:
    await micropip.install("humanize @ https://example.com/humanize-4.0-py3-none-any.whl")
except ValueError as e:
    outputs["url"] = str(e)
try:
    micropip._fetch("https://example.com/")
except OSError as e:
    outputs["fetch"] = str(e)
"#,
            ))
            .await;
        assert_ok(&response);
        let text = |key: &str| {
            response.outputs[key]
                .as_str()
                .unwrap_or_default()
                .to_string()
        };
        assert!(
            text("index").contains("Only these package indexes"),
            "{}",
            text("index")
        );
        assert!(text("url").contains("names a URL"), "{}", text("url"));
        assert!(text("fetch").contains("example.com"), "{}", text("fetch"));
    }
}

mod scientific {
    use super::*;

    #[tokio::test]
    async fn the_packages_input_installs_from_the_index_next_to_bundled_ones() {
        let Some(runtime) = runtime(true) else { return };
        let response = runtime
            .run(python(
                &["numpy", "humanize>=4"],
                r#"
import numpy, humanize, micropip
outputs["n"] = humanize.intcomma(int(numpy.int64(1234567)))
installed = micropip.list()
outputs["sources"] = [installed["humanize"]["source"], installed["numpy"]["source"]]
"#,
            ))
            .await;
        assert_ok(&response);
        assert_eq!(response.outputs["n"], "1,234,567");
        assert_eq!(response.outputs["sources"], json!(["micropip", "bundled"]));
    }

    #[tokio::test]
    async fn trimesh_from_the_index_exports_an_stl() {
        let Some(runtime) = runtime(true) else { return };
        let response = runtime
            .run(python(
                &["trimesh"],
                "import trimesh\nbox = trimesh.creation.box()\nbox.export('box.stl')\noutputs['faces'] = len(box.faces)",
            ))
            .await;
        assert_ok(&response);
        assert_eq!(response.outputs["faces"], 12);
        let stl = response
            .files
            .iter()
            .find(|f| f.path == "out/box.stl")
            .expect("box.stl is returned");
        assert_eq!(stl.bytes.len(), 84 + 12 * 50);
    }

    #[tokio::test]
    async fn a_package_that_is_not_on_the_index_fails_the_run_with_its_name() {
        let Some(runtime) = runtime(true) else { return };
        let response = runtime
            .run(python(
                &["flow-like-no-such-package-0d1e"],
                "outputs['ran'] = True",
            ))
            .await;
        assert_eq!(response.status, SandboxStatus::Error);
        let error = response.error.unwrap_or_default();
        assert!(
            error.contains("Installing packages failed")
                && error.contains("flow-like-no-such-package-0d1e"),
            "{error}"
        );
        assert!(response.outputs.get("ran").is_none());
    }
}

mod legacy_node {
    use super::*;

    fn plain_python_wasm() -> Option<PathBuf> {
        std::fs::read_dir(cache_dir().join("artifacts").join("python"))
            .ok()?
            .flatten()
            .map(|entry| entry.path().join("python.wasm"))
            .find(|path| path.exists())
    }

    #[tokio::test]
    async fn the_packages_pin_installs_and_honours_the_allowlist() {
        let Some(sandbox) = runtime(false) else {
            return;
        };
        sandbox.run(python(&[], "pass")).await;
        let wasm = plain_python_wasm().expect("the sandbox run downloads python.wasm");
        let runtime = PyodideRuntime::new(RuntimeConfig {
            wasm_binary_path: Some(wasm),
            ..Default::default()
        })
        .unwrap();
        let request = |packages: &[&str], allowlist: Option<Vec<String>>| ExecutionRequest {
            code: "import humanize\noutputs['n'] = humanize.intcomma(1234567)".to_string(),
            inputs: json!({}),
            packages: packages.iter().map(|p| p.to_string()).collect(),
            package_allowlist: allowlist,
            network_enabled: false,
            allowed_hosts: vec![],
            workspace: None,
            timeout: Duration::from_secs(240),
            memory_limit: 512 * 1024 * 1024,
        };

        let response = runtime.execute(request(&["humanize"], None)).await;
        assert!(
            response.success,
            "{:?}\n{}",
            response.error, response.stderr
        );
        assert_eq!(response.outputs["n"], "1,234,567");

        let refused = runtime
            .execute(request(&["humanize"], Some(vec!["requests".into()])))
            .await;
        assert!(!refused.success);
        let error = refused.error.unwrap_or_default();
        assert!(error.contains("not in the allowlist"), "{error}");
    }
}

#[cfg(feature = "wasix")]
mod wasix {
    use super::*;
    use flow_like_catalog_code_interpreter::sandbox::wasix::WasixHost;

    /// The pinned WASIX runtime and layer download once (~100 MB) into a cache kept between runs.
    fn host() -> Option<WasixHost> {
        if !(flag("SANDBOX_TEST_PYPI")
            && flag("SANDBOX_TEST_DOWNLOAD")
            && flag("SANDBOX_TEST_WASIX"))
        {
            eprintln!(
                "SKIPPED: set SANDBOX_TEST_PYPI=1 SANDBOX_TEST_DOWNLOAD=1 SANDBOX_TEST_WASIX=1"
            );
            return None;
        }
        Some(WasixHost::new(
            std::env::temp_dir().join("flow-wasix-tests"),
        ))
    }

    fn wasix_python(packages: &[&str], code: &str) -> SandboxRequest {
        let mut request = python(packages, code);
        request.limits.wall_time = Duration::from_secs(900);
        request
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn pure_and_native_wheels_install_from_the_input_and_from_code() {
        let Some(host) = host() else { return };
        let response = host
            .run_python(wasix_python(
                &["numpy", "ujson", "humanize"],
                r#"
import micropip
await micropip.install("orjson")
import humanize, numpy, orjson, ujson
installed = micropip.list()
outputs["n"] = humanize.intcomma(int(numpy.int64(1234567)))
outputs["json"] = [orjson.dumps({"a": 1}).decode(), ujson.dumps([2])]
outputs["sources"] = [installed[name]["source"] for name in ("ujson", "orjson", "numpy")]
outputs["orjson"] = installed["orjson"]["version"]
"#,
            ))
            .await;
        assert_ok(&response);
        assert_eq!(response.outputs["n"], "1,234,567");
        assert_eq!(response.outputs["json"], json!([r#"{"a":1}"#, "[2]"]));
        assert_eq!(
            response.outputs["sources"],
            json!(["micropip", "micropip", "bundled"])
        );
        let orjson = response.outputs["orjson"].as_str().unwrap_or_default();
        assert!(orjson.contains("+wasix"), "{orjson}");
        assert!(response.files.is_empty(), "{:?}", response.files);
    }
}
