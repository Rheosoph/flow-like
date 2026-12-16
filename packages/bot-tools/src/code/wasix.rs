//! `code_run` where the host has the WASIX sandbox (the executor, the desktop app, devices):
//! Python 3.13 with the scientific libraries always importable and the toolbox's programs
//! startable. JavaScript stays on the Wasmtime sandbox.

use std::sync::Arc;

use async_trait::async_trait;
use flow_like_catalog_code_interpreter::sandbox::wasix::{WasixHost, shared_wasix};

use super::backend::{LanguageSupport, RunRequest, RunResponse, SandboxBackend};
use super::catalog::{CatalogSandbox, run_response, sandbox_request, unknown_language};

const PYTHON: &str = "python";

pub struct WasixCodeSandbox {
    host: Arc<WasixHost>,
    javascript: CatalogSandbox,
}

impl WasixCodeSandbox {
    pub fn shared() -> Self {
        Self {
            host: shared_wasix(),
            javascript: CatalogSandbox::shared(),
        }
    }
}

#[async_trait]
impl SandboxBackend for WasixCodeSandbox {
    fn languages(&self) -> Vec<LanguageSupport> {
        let runtime = self.host.download_bytes();
        let layer = self.host.python_layer_download_bytes();
        self.javascript
            .languages()
            .into_iter()
            .map(|mut language| {
                if language.id == PYTHON {
                    language.installed = runtime == 0;
                    language.download_bytes = runtime;
                    language.packages_installed = layer == 0;
                    language.packages_download_bytes = layer;
                }
                language
            })
            .collect()
    }

    async fn run(&self, request: RunRequest) -> RunResponse {
        if request.language != PYTHON {
            return self.javascript.run(request).await;
        }
        match sandbox_request(request) {
            Some(sandbox) => run_response(self.host.run_python(sandbox).await),
            None => unknown_language(PYTHON),
        }
    }

    /// Python is left cold: hosts that run the bot loop serve WASIX from worker processes, each of
    /// which loads its own sandbox, so nothing in this process would get warm.
    async fn prewarm(&self, language: &str, packages: bool) -> Result<(), String> {
        if language == PYTHON {
            return Ok(());
        }
        self.javascript.prewarm(language, packages).await
    }
}
