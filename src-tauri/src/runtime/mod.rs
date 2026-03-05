pub mod lsp;
pub mod mcp;
pub mod protocol;
pub mod proxy;

use std::path::{Path, PathBuf};

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tracing::{info, warn};

use protocol::{FromRuntime, ToRuntime};

/// Execution result from a Deno code block.
#[derive(Debug)]
pub struct ExecResult {
    pub ok: bool,
    pub value: serde_json::Value,
    pub error: Option<protocol::StructuredError>,
}

/// A handle to the Deno harness directory. Spawns a fresh process per execution.
pub struct DenoRuntime {
    harness_path: PathBuf,
}

/// Pinned nixpkgs revision for reproducible `nix shell` invocations.
const NIXPKGS_REV: &str = "fef9403a3e4d31b0a23f0bacebbec52c248fbb51";

/// Build a `Command` that runs `deno` with the given args.
/// Prefers `nix shell` with a pinned nixpkgs for reproducibility.
/// Falls back to direct `deno` in PATH.
fn resolve_deno_command(deno_args: &[String]) -> Result<Command, RuntimeError> {
    if which::which("nix").is_ok() {
        let mut cmd = Command::new("nix");
        cmd.arg("shell")
            .arg(format!("github:NixOS/nixpkgs/{NIXPKGS_REV}#deno"))
            .arg("--command")
            .arg("deno")
            .args(deno_args);
        return Ok(cmd);
    }

    if which::which("deno").is_ok() {
        info!("nix not available, using deno from PATH");
        let mut cmd = Command::new("deno");
        cmd.args(deno_args);
        return Ok(cmd);
    }

    Err(RuntimeError::Spawn(
        "neither nix nor deno found — cannot start code execution runtime".into(),
    ))
}

impl DenoRuntime {
    /// Create a runtime handle for the given harness directory.
    /// Each call to `execute` spawns a fresh Deno process.
    pub fn spawn(harness_path: &Path) -> Result<Self, RuntimeError> {
        let main_ts = harness_path.join("main.ts");
        if !main_ts.exists() {
            return Err(RuntimeError::Config(format!(
                "harness entry point not found: {}",
                main_ts.display()
            )));
        }
        Ok(Self { harness_path: harness_path.to_path_buf() })
    }

    /// Execute a code block in a fresh Deno process and return the result.
    ///
    /// Sends the execute message, then drives the proxy loop until the
    /// result arrives, at which point the process exits naturally.
    pub async fn execute(
        &mut self,
        id: &str,
        code: &str,
        proxy_handler: &dyn proxy::ProxyHandler,
    ) -> Result<ExecResult, RuntimeError> {
        let main_ts = self.harness_path.join("main.ts");
        let deno_json = self.harness_path.join("deno.json");

        let deno_args = vec![
            "run".into(),
            "--no-prompt".into(),
            "--cached-only".into(),
            format!("--config={}", deno_json.display()),
            main_ts.to_string_lossy().into_owned(),
        ];

        let mut child = resolve_deno_command(&deno_args)?
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| RuntimeError::Spawn(format!("failed to spawn deno: {e}")))?;

        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| RuntimeError::Spawn("no stdin from deno process".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| RuntimeError::Spawn("no stdout from deno process".into()))?;

        if let Some(stderr) = child.stderr.take() {
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if !line.trim().is_empty() {
                        warn!(line, "deno stderr");
                    }
                }
            });
        }

        // Send the single execute message
        let msg = ToRuntime::Execute { id: id.to_string(), code: code.to_string() };
        let mut line = serde_json::to_string(&msg)
            .map_err(|e| RuntimeError::Protocol(e.to_string()))?;
        line.push('\n');
        stdin.write_all(line.as_bytes()).await
            .map_err(|e| RuntimeError::Io(e.to_string()))?;
        stdin.flush().await
            .map_err(|e| RuntimeError::Io(e.to_string()))?;

        // Drive the proxy loop until we get the result
        let mut stdout_lines = BufReader::new(stdout).lines();
        loop {
            let line = stdout_lines
                .next_line()
                .await
                .map_err(|e| RuntimeError::Io(e.to_string()))?
                .ok_or(RuntimeError::ProcessDied)?;

            if line.trim().is_empty() {
                continue;
            }

            let from: FromRuntime = serde_json::from_str(&line).map_err(|e| {
                warn!(line, error = %e, "deno: unparseable stdout line");
                RuntimeError::Protocol(format!("invalid JSON from deno: {e}"))
            })?;

            match from {
                FromRuntime::Result { id: ref result_id, ok, value, error }
                    if result_id == id =>
                {
                    return Ok(ExecResult { ok, value, error });
                }
                FromRuntime::Result { id: ref result_id, .. } => {
                    warn!(expected = id, got = result_id, "deno: result id mismatch, ignoring");
                }
                FromRuntime::ProxyRequest { id: proxy_id, method, params } => {
                    let response = proxy_handler.handle(&method, params).await;
                    let reply = match response {
                        Ok(value) => ToRuntime::ProxyResponse {
                            id: proxy_id,
                            result: Some(value),
                            error: None,
                        },
                        Err(e) => ToRuntime::ProxyResponse {
                            id: proxy_id,
                            result: None,
                            error: Some(e),
                        },
                    };
                    let mut reply_line = serde_json::to_string(&reply)
                        .map_err(|e| RuntimeError::Protocol(e.to_string()))?;
                    reply_line.push('\n');
                    stdin.write_all(reply_line.as_bytes()).await
                        .map_err(|e| RuntimeError::Io(e.to_string()))?;
                    stdin.flush().await
                        .map_err(|e| RuntimeError::Io(e.to_string()))?;
                }
                FromRuntime::Console { level, args } => {
                    let text: Vec<String> = args.iter().map(|a| format!("{a}")).collect();
                    info!(level, message = text.join(" "), "deno console");
                }
            }
        }
    }
}

/// Locate the harness directory. In dev, it's at the project root.
/// In production, it's bundled as a Tauri resource.
pub fn harness_path(app: &tauri::AppHandle) -> PathBuf {
    use tauri::Manager;

    // 1. FHS install: $out/share/ronna-lightspeed/harness/runtime
    //    (used by the nix buildRustPackage derivation)
    if let Ok(exe) = std::env::current_exe() {
        let fhs = exe
            .parent() // bin/
            .and_then(|p| p.parent()) // $out/
            .map(|p| p.join("share/ronna-lightspeed/harness/runtime"));
        if let Some(p) = fhs {
            if p.exists() {
                return p;
            }
        }
    }

    // 2. Tauri resource dir (tauri bundle — AppImage, deb, …)
    if let Ok(resource) = app
        .path()
        .resolve("harness/runtime", tauri::path::BaseDirectory::Resource)
    {
        if resource.exists() {
            return resource;
        }
    }

    // 3. Dev mode — relative to CARGO_MANIFEST_DIR
    harness_path_dev()
}

/// Dev-mode harness path (relative to CARGO_MANIFEST_DIR).
/// Usable without a Tauri AppHandle — for tests and CLI tools.
pub fn harness_path_dev() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap_or(Path::new("."))
        .join("harness")
        .join("runtime")
}

#[derive(Debug, thiserror::Error)]
pub enum RuntimeError {
    #[error("config: {0}")]
    Config(String),

    #[error("spawn: {0}")]
    Spawn(String),

    #[error("protocol: {0}")]
    Protocol(String),

    #[error("io: {0}")]
    Io(String),

    #[error("deno process died unexpectedly")]
    ProcessDied,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Minimal proxy handler that echoes back for store ops.
    struct TestProxy;

    #[async_trait::async_trait]
    impl proxy::ProxyHandler for TestProxy {
        async fn handle(
            &self,
            method: &str,
            _params: serde_json::Value,
        ) -> Result<serde_json::Value, String> {
            match method {
                "store.get" => Ok(json!("test_value")),
                "store.set" => Ok(serde_json::Value::Null),
                _ => Err(format!("unhandled: {method}")),
            }
        }
    }

    fn make_runtime() -> DenoRuntime {
        let harness = harness_path_dev();
        DenoRuntime::spawn(&harness).expect("failed to create deno runtime")
    }

    #[tokio::test]
    async fn execute_simple_expression() {
        let mut rt = make_runtime();
        let result = rt.execute("t1", "Ronna.submit({ value: 1 + 1 })", &TestProxy).await.unwrap();
        assert!(result.ok);
        assert_eq!(result.value, json!({ "value": 2 }));
    }

    #[tokio::test]
    async fn execute_string_return() {
        let mut rt = make_runtime();
        let result = rt
            .execute("t2", "export default { value: 'hello ' + 'world' }", &TestProxy)
            .await
            .unwrap();
        assert!(result.ok);
        assert_eq!(result.value, json!({ "value": "hello world" }));
    }

    #[tokio::test]
    async fn execute_error_propagation() {
        let mut rt = make_runtime();
        let result = rt
            .execute("t3", "throw new Error('boom')", &TestProxy)
            .await
            .unwrap();
        assert!(!result.ok);
        assert!(result.error.unwrap().message.contains("boom"));
    }

    #[tokio::test]
    async fn execute_multiple_blocks() {
        let mut rt = make_runtime();

        let r1 = rt.execute("a", "export default { value: 10 }", &TestProxy).await.unwrap();
        assert_eq!(r1.value, json!({ "value": 10 }));

        let r2 = rt.execute("b", "export default { value: 20 }", &TestProxy).await.unwrap();
        assert_eq!(r2.value, json!({ "value": 20 }));
    }

    #[tokio::test]
    async fn proxy_store_roundtrip() {
        let mut rt = make_runtime();
        let result = rt
            .execute(
                "p1",
                "const val = await Ronna.store.get('mykey'); Ronna.submit({ value: val });",
                &TestProxy,
            )
            .await
            .unwrap();
        assert!(result.ok);
        assert_eq!(result.value, json!({ "value": "test_value" }));
    }

}
