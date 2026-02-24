pub mod mcp;
pub mod pool;
pub mod protocol;
pub mod proxy;

use std::path::{Path, PathBuf};

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;
use tracing::{info, warn};

use protocol::{FromRuntime, ToRuntime};

/// Execution result from a Deno code block.
#[derive(Debug)]
pub struct ExecResult {
    pub ok: bool,
    pub value: serde_json::Value,
    pub error: Option<String>,
}

/// A running Deno process with stdin/stdout communication.
pub struct DenoRuntime {
    stdin: tokio::process::ChildStdin,
    line_rx: mpsc::UnboundedReceiver<String>,
    _child: tokio::process::Child,
}

impl DenoRuntime {
    /// Spawn a new Deno process running the harness REPL.
    pub fn spawn(harness_path: &Path, worktree: &Path) -> Result<Self, RuntimeError> {
        let main_ts = harness_path.join("main.ts");
        if !main_ts.exists() {
            return Err(RuntimeError::Config(format!(
                "harness entry point not found: {}",
                main_ts.display()
            )));
        }

        let worktree_str = worktree.to_string_lossy();

        let deno_json = harness_path.join("deno.json");

        let mut child = Command::new("deno")
            .arg("run")
            .arg("--no-prompt")
            .arg("--cached-only")
            .arg(format!("--config={}", deno_json.display()))
            .arg(format!("--allow-read={worktree_str}"))
            .arg(format!("--allow-write={worktree_str}"))
            .arg("--allow-run")
            .arg("--allow-env")
            .arg(&main_ts)
            .current_dir(worktree)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| RuntimeError::Spawn(format!("failed to spawn deno: {e}")))?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| RuntimeError::Spawn("no stdin from deno process".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| RuntimeError::Spawn("no stdout from deno process".into()))?;

        // Pipe stderr to tracing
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

        // Reader task: stdout lines → channel
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if tx.send(line).is_err() {
                    break;
                }
            }
            info!("deno stdout reader ended");
        });

        info!(harness = %main_ts.display(), worktree = %worktree.display(), "spawned deno runtime");

        Ok(Self {
            stdin,
            line_rx: rx,
            _child: child,
        })
    }

    /// Execute a code block and return the result.
    ///
    /// Handles interleaved proxy requests: if Deno sends a `proxy_request`
    /// before the final `result`, we resolve it via the proxy handler and
    /// respond before continuing to wait for the result.
    pub async fn execute(
        &mut self,
        id: &str,
        code: &str,
        proxy_handler: &dyn proxy::ProxyHandler,
    ) -> Result<ExecResult, RuntimeError> {
        let msg = ToRuntime::Execute {
            id: id.to_string(),
            code: code.to_string(),
        };
        self.send(&msg).await?;

        // Read lines until we get the result for our execution id.
        // Proxy requests are handled inline.
        loop {
            let line = self
                .line_rx
                .recv()
                .await
                .ok_or_else(|| RuntimeError::ProcessDied)?;

            if line.trim().is_empty() {
                continue;
            }

            let from: FromRuntime = serde_json::from_str(&line).map_err(|e| {
                warn!(line, error = %e, "deno: unparseable stdout line");
                RuntimeError::Protocol(format!("invalid JSON from deno: {e}"))
            })?;

            match from {
                FromRuntime::Result {
                    id: ref result_id,
                    ok,
                    value,
                    error,
                } if result_id == id => {
                    return Ok(ExecResult { ok, value, error });
                }
                FromRuntime::Result { id: ref result_id, .. } => {
                    warn!(expected = id, got = result_id, "deno: result id mismatch, ignoring");
                }
                FromRuntime::ProxyRequest {
                    id: proxy_id,
                    method,
                    params,
                } => {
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
                    self.send(&reply).await?;
                }
                FromRuntime::Console { level, args } => {
                    let text: Vec<String> = args.iter().map(|a| format!("{a}")).collect();
                    info!(level, message = text.join(" "), "deno console");
                }
            }
        }
    }

    async fn send(&mut self, msg: &ToRuntime) -> Result<(), RuntimeError> {
        let mut line =
            serde_json::to_string(msg).map_err(|e| RuntimeError::Protocol(e.to_string()))?;
        line.push('\n');
        self.stdin
            .write_all(line.as_bytes())
            .await
            .map_err(|e| RuntimeError::Io(e.to_string()))?;
        self.stdin
            .flush()
            .await
            .map_err(|e| RuntimeError::Io(e.to_string()))?;
        Ok(())
    }
}

/// Locate the harness directory. In dev, it's at the project root.
/// In production, it's bundled as a Tauri resource.
pub fn harness_path(app: &tauri::AppHandle) -> PathBuf {
    use tauri::Manager;

    // Try Tauri resource resolver first (production build)
    if let Ok(resource) = app
        .path()
        .resolve("harness/runtime", tauri::path::BaseDirectory::Resource)
    {
        if resource.exists() {
            return resource;
        }
    }

    // Fallback: dev mode — relative to the project root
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

/// Code Execution Runtime — the shared entry point for all code execution.
/// Encapsulates the Deno runtime pool and the proxy handler's Store dependency.
/// MCP, Tauri commands, and future providers all route through here.
#[derive(Clone)]
pub struct CodeExecutionRuntime {
    pool: pool::RuntimePool,
    store: crate::store::Store,
}

impl CodeExecutionRuntime {
    pub fn new(pool: pool::RuntimePool, store: crate::store::Store) -> Self {
        Self { pool, store }
    }

    pub async fn execute(
        &self,
        conversation_id: i64,
        code: &str,
        worktree: &Path,
    ) -> Result<ExecResult, RuntimeError> {
        let mut rt = self.pool.acquire(conversation_id, worktree)?;
        let proxy_handler = proxy::AppProxyHandler::new(&self.store, conversation_id);
        let exec_id = uuid::Uuid::new_v4().to_string();
        let result = rt.execute(&exec_id, code, &proxy_handler).await;
        self.pool.release(conversation_id, rt);
        result
    }

    pub fn remove(&self, conversation_id: i64) {
        self.pool.remove(conversation_id);
    }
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

    fn spawn_runtime() -> DenoRuntime {
        let harness = harness_path_dev();
        let worktree = std::env::temp_dir();
        DenoRuntime::spawn(&harness, &worktree).expect("failed to spawn deno")
    }

    #[tokio::test]
    async fn execute_simple_expression() {
        let mut rt = spawn_runtime();
        let result = rt.execute("t1", "return 1 + 1", &TestProxy).await.unwrap();
        assert!(result.ok);
        assert_eq!(result.value, json!(2));
    }

    #[tokio::test]
    async fn execute_string_return() {
        let mut rt = spawn_runtime();
        let result = rt
            .execute("t2", "return 'hello ' + 'world'", &TestProxy)
            .await
            .unwrap();
        assert!(result.ok);
        assert_eq!(result.value, json!("hello world"));
    }

    #[tokio::test]
    async fn execute_error_propagation() {
        let mut rt = spawn_runtime();
        let result = rt
            .execute("t3", "throw new Error('boom')", &TestProxy)
            .await
            .unwrap();
        assert!(!result.ok);
        assert!(result.error.unwrap().contains("boom"));
    }

    #[tokio::test]
    async fn execute_multiple_blocks() {
        let mut rt = spawn_runtime();

        let r1 = rt.execute("a", "return 10", &TestProxy).await.unwrap();
        assert_eq!(r1.value, json!(10));

        let r2 = rt.execute("b", "return 20", &TestProxy).await.unwrap();
        assert_eq!(r2.value, json!(20));
    }

    #[tokio::test]
    async fn state_persists_across_executions() {
        let mut rt = spawn_runtime();

        rt.execute("s1", "globalThis.counter = 42", &TestProxy)
            .await
            .unwrap();

        let result = rt
            .execute("s2", "return globalThis.counter", &TestProxy)
            .await
            .unwrap();
        assert!(result.ok);
        assert_eq!(result.value, json!(42));
    }

    #[tokio::test]
    async fn proxy_store_roundtrip() {
        let mut rt = spawn_runtime();
        let result = rt
            .execute(
                "p1",
                "const val = await store.get('mykey'); return val;",
                &TestProxy,
            )
            .await
            .unwrap();
        assert!(result.ok);
        assert_eq!(result.value, json!("test_value"));
    }

    #[tokio::test]
    async fn fs_operations() {
        let mut rt = spawn_runtime();
        let tmp = std::env::temp_dir().join("ronna_test_fs");
        let _ = std::fs::create_dir_all(&tmp);

        let test_file = tmp.join("test.txt");
        std::fs::write(&test_file, "hello from rust").unwrap();

        let code = format!(
            "const content = await fs.read('{}'); return content;",
            test_file.display()
        );
        let result = rt.execute("f1", &code, &TestProxy).await.unwrap();
        assert!(result.ok);
        assert_eq!(result.value, json!("hello from rust"));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn pool_acquire_release() {
        let harness = harness_path_dev();
        let pool = pool::RuntimePool::new(harness);
        let worktree = std::env::temp_dir();

        let mut rt = pool.acquire(999, &worktree).unwrap();
        let result = rt.execute("p1", "return 'pooled'", &TestProxy).await.unwrap();
        assert_eq!(result.value, json!("pooled"));

        pool.release(999, rt);

        // Re-acquire same conversation — should reuse
        let mut rt2 = pool.acquire(999, &worktree).unwrap();
        let result2 = rt2.execute("p2", "return 'reused'", &TestProxy).await.unwrap();
        assert_eq!(result2.value, json!("reused"));

        pool.remove(999);
    }
}
