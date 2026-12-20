use std::sync::Arc;

use async_trait::async_trait;
use flow_like_catalog_code_interpreter::sandbox::{
    Language, NetworkPolicy, SandboxFile, SandboxRequest, SandboxResponse, SandboxRuntime,
    SandboxStatus, shared_runtime,
};
use flow_like_types::Bytes;

use super::backend::{LanguageSupport, RunRequest, RunResponse, RunStatus, SandboxBackend};

pub struct CatalogSandbox {
    runtime: Arc<SandboxRuntime>,
}

impl CatalogSandbox {
    pub fn shared() -> Self {
        Self {
            runtime: shared_runtime(),
        }
    }

    pub fn new(runtime: Arc<SandboxRuntime>) -> Self {
        Self { runtime }
    }
}

pub(super) fn unknown_language(language: &str) -> RunResponse {
    failed(
        RunStatus::Unavailable,
        format!("Unknown language '{language}'"),
    )
}

fn failed(status: RunStatus, message: String) -> RunResponse {
    RunResponse {
        status,
        outputs: serde_json::Value::Null,
        stdout: String::new(),
        stderr: String::new(),
        error: Some(message),
        files: Vec::new(),
        truncated: false,
        duration_ms: 0,
    }
}

#[async_trait]
impl SandboxBackend for CatalogSandbox {
    fn languages(&self) -> Vec<LanguageSupport> {
        self.runtime
            .languages()
            .into_iter()
            .map(|info| LanguageSupport {
                id: info.id.to_string(),
                installed: info.installed,
                download_bytes: info.download_bytes,
                packages: info.packages.iter().map(|p| p.to_string()).collect(),
                packages_installed: info.packages_installed,
                packages_download_bytes: info.packages_download_bytes,
            })
            .collect()
    }

    async fn run(&self, request: RunRequest) -> RunResponse {
        let language = request.language.clone();
        match sandbox_request(request) {
            Some(sandbox) => run_response(self.runtime.run(sandbox).await),
            None => unknown_language(&language),
        }
    }

    async fn prewarm(&self, language: &str, packages: bool) -> Result<(), String> {
        let Some(language) = Language::parse(language) else {
            return Ok(());
        };
        let Some(info) = self
            .runtime
            .languages()
            .into_iter()
            .find(|info| info.language == language)
        else {
            return Ok(());
        };
        let prepared = if packages && !info.packages.is_empty() {
            if !info.packages_installed {
                return Ok(());
            }
            self.runtime.prepare_packages().await
        } else {
            if !info.installed {
                return Ok(());
            }
            self.runtime.prepare(language).await
        };
        prepared.map_err(|error| format!("{error:#}"))
    }
}

/// `None` for a language the sandbox doesn't know.
pub(super) fn sandbox_request(request: RunRequest) -> Option<SandboxRequest> {
    let language = Language::parse(&request.language)?;
    let mut sandbox = SandboxRequest::new(language, request.code);
    sandbox.files = request
        .files
        .into_iter()
        .map(|(path, bytes)| SandboxFile::new(path, bytes.to_vec()))
        .collect();
    sandbox.limits.wall_time = request.wall_time;
    sandbox.limits.memory_bytes = request.memory_bytes;
    sandbox.limits.max_input_bytes = request.max_input_bytes;
    sandbox.packages = request.packages;
    if !request.network_hosts.is_empty() {
        sandbox.network = NetworkPolicy::AllowHosts(request.network_hosts);
    }
    Some(sandbox)
}

pub(super) fn run_response(response: SandboxResponse) -> RunResponse {
    RunResponse {
        status: match response.status {
            SandboxStatus::Ok => RunStatus::Ok,
            SandboxStatus::Error => RunStatus::Error,
            SandboxStatus::Timeout => RunStatus::Timeout,
            SandboxStatus::OutOfMemory => RunStatus::OutOfMemory,
            SandboxStatus::FuelExhausted => RunStatus::FuelExhausted,
            SandboxStatus::Unavailable => RunStatus::Unavailable,
        },
        outputs: response.outputs,
        stdout: response.stdout,
        stderr: response.stderr,
        error: response.error,
        truncated: response.truncated.stdout
            || response.truncated.stderr
            || response.truncated.files,
        duration_ms: response.duration_ms,
        files: response
            .files
            .into_iter()
            .map(|file| (file.path, Bytes::from(file.bytes)))
            .collect(),
    }
}
