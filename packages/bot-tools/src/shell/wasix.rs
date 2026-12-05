//! `shell_run` where the host has no shell of its own (the executor): bash, coreutils and
//! Python in a WASIX sandbox over an in-memory copy of the working directory. The guest never
//! sees a host path, and nothing it creates can point outside the copy.

use std::path::{Path, PathBuf};

use async_trait::async_trait;
use flow_like_catalog_code_interpreter::sandbox::wasix::{
    PYTHON_LAYER_PATH, WasixHost, python_env, shared_wasix,
};
use flow_like_wasix::workspace::{CopyLimits, load_dir, store_dir};
use flow_like_wasix::{DynFsMemoryLimiter, FsBudget, Mount, SandboxRun};

use super::backend::{ShellBackend, ShellRequest, ShellResponse};
use crate::env::Limits;

const GUEST_ROOT: &str = "/workspace";
/// What one call may hold in memory of the working directory.
const MAX_TOTAL_BYTES: u64 = 512 * 1024 * 1024;
/// What one call may hold in memory in files: the copy of the working directory, what the
/// commands write there and to `/tmp`.
const FILE_BUDGET_BYTES: usize = 1024 * 1024 * 1024;

pub struct WasixShell {
    root: tempfile::TempDir,
    copy: CopyLimits,
}

impl WasixShell {
    /// A shell over a fresh, empty working directory; `shell_run` fills it from the workspace.
    pub fn new(limits: &Limits) -> std::io::Result<Self> {
        Ok(Self {
            root: tempfile::tempdir()?,
            copy: CopyLimits {
                max_files: limits.shell_pull_max_files,
                max_file_bytes: limits.shell_sync_file_bytes,
                max_total_bytes: MAX_TOTAL_BYTES,
            },
        })
    }
}

fn guest_cwd(cwd: &str) -> String {
    match cwd.trim_matches('/') {
        "" | "." => GUEST_ROOT.to_string(),
        relative => format!("{GUEST_ROOT}/{relative}"),
    }
}

/// `python3` for `/usr/bin/python3`: the sandbox starts programs by name.
fn program_name(program: &str) -> String {
    Path::new(program)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| program.to_string())
}

/// The library layer for `python` in the shell. A shell without it still runs.
async fn python_layer(host: &WasixHost, budget: &DynFsMemoryLimiter) -> Result<Mount, String> {
    host.python_layer()
        .await
        .and_then(|layer| layer.filesystem(budget))
        .map(|site| (PYTHON_LAYER_PATH.to_string(), site as _))
        .map_err(|error| format!("{error:#}"))
}

fn not_started(message: String) -> ShellResponse {
    ShellResponse {
        spawn_error: Some(message),
        sandboxed: true,
        ..ShellResponse::default()
    }
}

#[async_trait]
impl ShellBackend for WasixShell {
    fn root(&self) -> PathBuf {
        self.root.path().to_path_buf()
    }

    async fn run(
        &self,
        request: ShellRequest,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> ShellResponse {
        let host = shared_wasix();
        let sandbox = match host.sandbox().await {
            Ok(sandbox) => sandbox,
            Err(error) => return not_started(format!("The sandbox could not start: {error:#}")),
        };
        let budget = FsBudget::shared(FILE_BUDGET_BYTES);
        let workspace = match load_dir(self.root.path(), self.copy, &budget).await {
            Ok(workspace) => workspace,
            Err(error) => {
                return not_started(format!(
                    "The working directory could not be copied into the sandbox: {error:#}"
                ));
            }
        };
        let (command, args) = if request.script {
            ("bash".to_string(), vec!["-c".to_string(), request.program])
        } else {
            (program_name(&request.program), request.args)
        };
        let mut env = request.env;
        env.push(("HOME".to_string(), GUEST_ROOT.to_string()));
        let mut mounts: Vec<Mount> = vec![(GUEST_ROOT.to_string(), workspace.clone())];
        let layer = python_layer(&host, &budget).await;
        if let Ok(site) = &layer {
            env.extend(python_env());
            mounts.push(site.clone());
        }
        let output = sandbox
            .run(
                SandboxRun {
                    command,
                    args,
                    env,
                    cwd: Some(guest_cwd(&request.cwd)),
                    stdin: request.stdin.map(String::into_bytes).unwrap_or_default(),
                    mounts,
                    egress: None,
                    wall_time: request.wall_time,
                    output_bytes: request.output_bytes,
                    fs_budget: budget,
                },
                cancelled,
            )
            .await;
        if let Some(error) = output.start_error {
            return not_started(error);
        }

        let mut stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        if let Some(error) = &output.error {
            stderr.push_str(&format!("\n[sandbox] {error}"));
        }
        if let Err(error) = layer {
            stderr.push_str(&format!(
                "\n[sandbox] Python's libraries (numpy, pandas, ...) are unavailable: {error}"
            ));
        }
        if let Err(error) = store_dir(&*workspace, self.root.path(), self.copy).await {
            stderr.push_str(&format!(
                "\n[sandbox] Changed files could not be saved: {error:#}"
            ));
        }
        ShellResponse {
            exit_code: output.exit_code,
            timed_out: output.timed_out,
            cancelled: output.cancelled,
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr,
            stdout_omitted: output.stdout_omitted,
            stderr_omitted: output.stderr_omitted,
            duration_ms: output.duration.as_millis() as u64,
            spawn_error: None,
            sandboxed: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn working_directories_map_under_the_workspace() {
        assert_eq!(guest_cwd(""), "/workspace");
        assert_eq!(guest_cwd("."), "/workspace");
        assert_eq!(guest_cwd("data/raw"), "/workspace/data/raw");
        assert_eq!(guest_cwd("/data/"), "/workspace/data");
    }

    #[test]
    fn programs_start_by_name() {
        assert_eq!(program_name("/usr/bin/python3"), "python3");
        assert_eq!(program_name("ls"), "ls");
    }
}
