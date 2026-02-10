pub mod escalation;
pub mod profile;

use std::path::Path;
use std::time::Duration;

use tokio::process::Command;
use tracing::{info, warn};

use profile::SandboxProfile;

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, thiserror::Error)]
pub enum SandboxError {
    #[error("command failed with exit code {code}: {stderr}")]
    CommandFailed { code: i32, stderr: String },

    #[error("command timed out after {0:?}")]
    Timeout(Duration),

    #[error("bwrap not found — is bubblewrap installed?")]
    BwrapNotFound,

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone)]
pub struct CommandOutput {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: i32,
}

pub struct Sandbox {
    profile: SandboxProfile,
}

impl Sandbox {
    pub fn new(profile: SandboxProfile) -> Self {
        Self { profile }
    }

    pub async fn execute(
        &self,
        command: &str,
        working_dir: Option<&Path>,
        timeout: Option<Duration>,
    ) -> Result<CommandOutput, SandboxError> {
        let timeout = timeout.unwrap_or(DEFAULT_TIMEOUT);
        let bwrap_args = self.profile.to_bwrap_args();

        let work_dir = working_dir
            .unwrap_or(&self.profile.worktree_path)
            .to_string_lossy()
            .into_owned();

        let mut cmd = Command::new("bwrap");
        cmd.args(&bwrap_args)
            .arg("--chdir")
            .arg(&work_dir)
            .arg("--")
            .arg("sh")
            .arg("-c")
            .arg(command);

        info!(command, working_dir = %work_dir, "executing sandboxed command");

        let result = tokio::time::timeout(timeout, cmd.output()).await;

        match result {
            Ok(Ok(output)) => {
                let stdout = String::from_utf8_lossy(&output.stdout).to_string();
                let stderr = String::from_utf8_lossy(&output.stderr).to_string();
                let exit_code = output.status.code().unwrap_or(-1);

                if !output.status.success() {
                    warn!(exit_code, stderr = %stderr.trim(), "sandboxed command failed");
                }

                Ok(CommandOutput {
                    stdout,
                    stderr,
                    exit_code,
                })
            }
            Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => {
                Err(SandboxError::BwrapNotFound)
            }
            Ok(Err(e)) => Err(SandboxError::Io(e)),
            Err(_) => Err(SandboxError::Timeout(timeout)),
        }
    }
}
