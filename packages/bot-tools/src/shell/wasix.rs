//! `shell_run` in the WASIX sandbox, on the executor, the desktop app and devices: bash,
//! coreutils and Python over an in-memory copy of the working directory. The guest never sees a
//! host path, and nothing it creates can point outside the copy.

use std::path::{Path, PathBuf};

use async_trait::async_trait;
use flow_like_catalog_code_interpreter::sandbox::wasix::{
    DirFailure, DirRun, LayerUse, shared_wasix,
};
use flow_like_wasix::workspace::CopyLimits;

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
        let (command, args) = if request.script {
            ("bash".to_string(), vec!["-c".to_string(), request.program])
        } else {
            (program_name(&request.program), request.args)
        };
        let mut env = request.env;
        env.push(("HOME".to_string(), GUEST_ROOT.to_string()));
        let run = DirRun {
            command,
            args,
            env,
            cwd: Some(guest_cwd(&request.cwd)),
            stdin: request.stdin.unwrap_or_default(),
            dir: self.root.path().to_path_buf(),
            guest_dir: GUEST_ROOT.to_string(),
            max_files: self.copy.max_files,
            max_file_bytes: self.copy.max_file_bytes,
            max_total_bytes: self.copy.max_total_bytes,
            file_budget: FILE_BUDGET_BYTES,
            layer: LayerUse::Optional,
            hosts: None,
            wall_time_ms: u64::try_from(request.wall_time.as_millis()).unwrap_or(u64::MAX),
            output_bytes: request.output_bytes,
            micropip: false,
        };
        let output = match shared_wasix().run_dir(run, cancelled).await {
            Ok(output) => output,
            Err(DirFailure::Unavailable(error)) => {
                return not_started(format!("The sandbox could not start: {error}"));
            }
            Err(DirFailure::NotStarted(error)) => return not_started(error),
        };

        let mut stderr = output.stderr;
        if let Some(error) = &output.error {
            stderr.push_str(&format!("\n[sandbox] {error}"));
        }
        if let Some(error) = &output.layer_error {
            stderr.push_str(&format!(
                "\n[sandbox] Python's libraries (numpy, pandas, ...) are unavailable: {error}"
            ));
        }
        if let Some(error) = &output.store_error {
            stderr.push_str(&format!(
                "\n[sandbox] Changed files could not be saved: {error}"
            ));
        }
        ShellResponse {
            exit_code: output.exit_code,
            timed_out: output.timed_out,
            cancelled: output.cancelled,
            stdout: output.stdout,
            stderr,
            stdout_omitted: output.stdout_omitted,
            stderr_omitted: output.stderr_omitted,
            duration_ms: output.duration_ms,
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
