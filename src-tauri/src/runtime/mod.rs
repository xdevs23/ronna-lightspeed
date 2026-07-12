pub mod lsp;
pub mod mcp;
pub mod protocol;
pub mod proxy;
pub mod sparse_file;
pub mod web;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tracing::{info, warn};

use protocol::{
    InboundMessage, JsonRpcErrorResponse, JsonRpcRequest, JsonRpcResponse,
    StructuredError, INTERNAL_ERROR, METHOD_NOT_FOUND,
};
use proxy::{ProxyResponse, Subscription};

/// Global request id counter — unique across all runtime instances.
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn next_request_id() -> u64 {
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

/// Execution result from a Deno code block.
#[derive(Debug)]
pub struct ExecResult {
    pub ok: bool,
    pub value: serde_json::Value,
    pub error: Option<StructuredError>,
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

/// Serialize a value to an NDJSON line and write it to the given writer.
async fn write_message(
    writer: &mut (impl AsyncWriteExt + Unpin),
    msg: &impl serde::Serialize,
) -> Result<(), RuntimeError> {
    let mut line = serde_json::to_string(msg)
        .map_err(|e| RuntimeError::Protocol(e.to_string()))?;
    line.push('\n');
    writer.write_all(line.as_bytes()).await
        .map_err(|e| RuntimeError::Io(e.to_string()))?;
    writer.flush().await
        .map_err(|e| RuntimeError::Io(e.to_string()))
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
    /// Sends the execute request, then drives the message loop until the
    /// response arrives, at which point the process exits naturally.
    pub async fn execute(
        &mut self,
        _id: &str,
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

        // Send JSON-RPC execute request
        let exec_id = next_request_id();
        let request = JsonRpcRequest::new(
            exec_id,
            "execute",
            Some(json!({ "code": code })),
        );
        write_message(&mut stdin, &request).await?;

        // Active subscriptions keyed by subscription id (= original request id)
        let mut subscriptions: std::collections::HashMap<u64, Box<dyn Subscription>> =
            std::collections::HashMap::new();

        // Drive the message loop until we get the execute response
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

            let value: serde_json::Value = serde_json::from_str(&line).map_err(|e| {
                warn!(line, error = %e, "deno: unparseable stdout line");
                RuntimeError::Protocol(format!("invalid JSON from deno: {e}"))
            })?;

            let msg = InboundMessage::parse(value).map_err(|e| {
                warn!(line, error = %e, "deno: invalid JSON-RPC message");
                RuntimeError::Protocol(e)
            })?;

            match msg {
                // Execute response (success)
                InboundMessage::Response { id, result } if id == exec_id => {
                    return Ok(ExecResult {
                        ok: true,
                        value: result,
                        error: None,
                    });
                }

                // Execute response (error)
                InboundMessage::ErrorResponse { id, error } if id == exec_id => {
                    let structured = error.data
                        .as_ref()
                        .and_then(|d| serde_json::from_value::<StructuredError>(d.clone()).ok())
                        .unwrap_or_else(|| StructuredError {
                            name: "Error".into(),
                            message: error.message.clone(),
                            line: None,
                            column: None,
                        });
                    return Ok(ExecResult {
                        ok: false,
                        value: serde_json::Value::Null,
                        error: Some(structured),
                    });
                }

                // Subscription pull request
                InboundMessage::Request { id, method, params }
                    if method == "stream.pull" =>
                {
                    let sub_id = params.get("subscription")
                        .and_then(|v| v.as_u64())
                        .ok_or_else(|| RuntimeError::Protocol("stream.pull: missing subscription id".into()))?;

                    if let Some(sub) = subscriptions.get_mut(&sub_id) {
                        match sub.next_batch().await {
                            Ok((results, done)) => {
                                let reply = JsonRpcResponse::new(id, json!({
                                    "results": results,
                                    "done": done,
                                }));
                                write_message(&mut stdin, &reply).await?;
                                if done {
                                    subscriptions.remove(&sub_id);
                                }
                            }
                            Err(e) => {
                                subscriptions.remove(&sub_id);
                                let reply = JsonRpcErrorResponse::new(id, INTERNAL_ERROR, e, None);
                                write_message(&mut stdin, &reply).await?;
                            }
                        }
                    } else {
                        let reply = JsonRpcErrorResponse::new(
                            id, METHOD_NOT_FOUND,
                            format!("no subscription with id {sub_id}"), None,
                        );
                        write_message(&mut stdin, &reply).await?;
                    }
                }

                // Subscription cancel notification
                InboundMessage::Notification { method, params }
                    if method == "stream.cancel" =>
                {
                    if let Some(sub_id) = params.get("subscription").and_then(|v| v.as_u64()) {
                        subscriptions.remove(&sub_id);
                        info!(sub_id, "subscription cancelled");
                    }
                }

                // Proxy request from Deno
                InboundMessage::Request { id, method, params } => {
                    let response = proxy_handler.handle(&method, params).await;
                    match response {
                        Ok(ProxyResponse::Value(value)) => {
                            let reply = JsonRpcResponse::new(id, value);
                            write_message(&mut stdin, &reply).await?;
                        }
                        Ok(ProxyResponse::Stream(sub)) => {
                            subscriptions.insert(id, sub);
                            let reply = JsonRpcResponse::new(id, json!({
                                "subscription": id,
                            }));
                            write_message(&mut stdin, &reply).await?;
                        }
                        Err(e) => {
                            let reply = JsonRpcErrorResponse::new(id, INTERNAL_ERROR, e, None);
                            write_message(&mut stdin, &reply).await?;
                        }
                    }
                }

                // Console notification
                InboundMessage::Notification { method, params } if method == "console" => {
                    let level = params.get("level").and_then(|v| v.as_str()).unwrap_or("log");
                    let args = params.get("args").and_then(|v| v.as_array());
                    let text: String = args
                        .map(|a| a.iter().map(|v| format!("{v}")).collect::<Vec<_>>().join(" "))
                        .unwrap_or_default();
                    info!(level, message = text, "deno console");
                }

                // Response for a different id — ignore
                InboundMessage::Response { id, .. } | InboundMessage::ErrorResponse { id, .. } => {
                    warn!(expected = exec_id, got = id, "deno: response id mismatch, ignoring");
                }

                // Unknown notification
                InboundMessage::Notification { method, .. } => {
                    warn!(method, "deno: unknown notification, ignoring");
                }
            }
        }
    }
}

/// Locate the harness directory. In dev, it's at the project root.
/// In production, it's bundled as a Tauri resource.
pub fn harness_path<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> PathBuf {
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
        ) -> Result<proxy::ProxyResponse, String> {
            match method {
                "store.get" => Ok(proxy::ProxyResponse::Value(json!("test_value"))),
                "store.set" => Ok(proxy::ProxyResponse::Value(serde_json::Value::Null)),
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
