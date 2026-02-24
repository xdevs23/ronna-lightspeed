use std::sync::Arc;

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use dashmap::DashMap;
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tracing::{info, warn};

/// A code execution request forwarded from MCP to Ronna's turn system.
#[derive(Debug)]
pub struct CodeExecRequest {
    pub conversation_id: i64,
    pub code: String,
}

// --- MCP server ---

pub struct McpServer {
    tokens: DashMap<String, i64>,
    exec_tx: mpsc::UnboundedSender<CodeExecRequest>,
    port: u16,
}

impl McpServer {
    /// Bind synchronously to get an OS-assigned port. Call `spawn` to start serving.
    pub fn bind(
        exec_tx: mpsc::UnboundedSender<CodeExecRequest>,
    ) -> std::io::Result<(Arc<Self>, std::net::TcpListener)> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        listener.set_nonblocking(true)?;

        info!(port, "MCP server bound");

        let server = Arc::new(Self {
            tokens: DashMap::new(),
            exec_tx,
            port,
        });

        Ok((server, listener))
    }

    /// Start serving in the background on the tokio runtime.
    pub fn spawn(self: &Arc<Self>, listener: std::net::TcpListener) {
        let state = self.clone();
        tauri::async_runtime::spawn(async move {
            let listener = tokio::net::TcpListener::from_std(listener)
                .expect("failed to convert TcpListener to tokio");
            let app = build_router(state);
            info!("MCP server serving");
            if let Err(e) = axum::serve(listener, app).await {
                warn!(error = %e, "MCP server exited with error");
            }
        });
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// Register a bearer token for a conversation. Returns `{conversation_id}:{secret}`.
    pub fn register_token(&self, conversation_id: i64) -> String {
        let secret = uuid::Uuid::new_v4().to_string();
        self.tokens.insert(secret.clone(), conversation_id);
        format!("{conversation_id}:{secret}")
    }

    /// Revoke all tokens for a conversation.
    pub fn revoke_tokens(&self, conversation_id: i64) {
        self.tokens.retain(|_, &mut cid| cid != conversation_id);
    }

    fn validate_token(&self, raw: &str) -> Option<i64> {
        let (id_str, secret) = raw.split_once(':')?;
        let conversation_id: i64 = id_str.parse().ok()?;
        let entry = self.tokens.get(secret)?;
        (*entry == conversation_id).then_some(conversation_id)
    }
}

// --- Axum router ---

fn build_router(state: Arc<McpServer>) -> Router {
    Router::new()
        .route("/mcp", post(handle_mcp))
        .with_state(state)
}

// --- JSON-RPC helpers ---

fn rpc_ok(id: &Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn rpc_err(id: &Value, code: i32, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn tool_result_text(id: &Value, text: &str) -> Value {
    rpc_ok(id, json!({ "content": [{ "type": "text", "text": text }] }))
}

fn tool_result_error(id: &Value, text: String) -> Value {
    rpc_ok(id, json!({ "content": [{ "type": "text", "text": text }], "isError": true }))
}

// --- Request handler ---

async fn handle_mcp(
    State(server): State<Arc<McpServer>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let token = match headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
    {
        Some(t) => t,
        None => return (StatusCode::UNAUTHORIZED, Json(json!({"error": "missing Authorization"}))),
    };

    let conversation_id = match server.validate_token(token) {
        Some(id) => id,
        None => return (StatusCode::UNAUTHORIZED, Json(json!({"error": "invalid token"}))),
    };

    let method = body["method"].as_str().unwrap_or("");
    let id = &body["id"];

    // JSON-RPC notifications have no id → 202 Accepted
    if id.is_null() {
        return (StatusCode::ACCEPTED, Json(json!(null)));
    }

    info!(method, conversation_id, "MCP request");

    let result = match method {
        "initialize" => rpc_ok(id, json!({
            "protocolVersion": "2025-06-18",
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "ronna", "version": "0.1.0" },
        })),
        "ping" => rpc_ok(id, json!({})),
        "tools/list" => rpc_ok(id, json!({
            "tools": [execute_code_tool_def()]
        })),
        "tools/call" => {
            dispatch_tool_call(&server, id, &body["params"], conversation_id)
        }
        _ => rpc_err(id, -32601, &format!("method not found: {method}")),
    };

    (StatusCode::OK, Json(result))
}

fn execute_code_tool_def() -> Value {
    json!({
        "name": "execute_code",
        "description": "Execute TypeScript code in a sandboxed Deno runtime with access to fs, shell, http, store, lsp, and agent SDKs. Code runs as an async function body — use `return` to produce a value. State persists across calls within the same conversation.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "code": {
                    "type": "string",
                    "description": "TypeScript code to execute as an async function body."
                }
            },
            "required": ["code"]
        }
    })
}

// --- Tool dispatch (fire-and-forget → Ronna handles execution) ---

fn dispatch_tool_call(
    server: &McpServer,
    id: &Value,
    params: &Value,
    conversation_id: i64,
) -> Value {
    let tool_name = params["name"].as_str().unwrap_or("");
    if tool_name != "execute_code" {
        return rpc_err(id, -32602, &format!("unknown tool: {tool_name}"));
    }

    let code = match params["arguments"]["code"].as_str() {
        Some(c) => c,
        None => return rpc_err(id, -32602, "missing 'code' argument"),
    };

    let request = CodeExecRequest {
        conversation_id,
        code: code.to_owned(),
    };

    match server.exec_tx.send(request) {
        Ok(()) => tool_result_text(id, "Code execution request acknowledged. The result will be delivered as a system message."),
        Err(_) => tool_result_error(id, "Code execution channel closed".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn setup() -> (Arc<McpServer>, u16, mpsc::UnboundedReceiver<CodeExecRequest>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let (server, listener) = McpServer::bind(tx).unwrap();
        let port = server.port();
        server.spawn(listener);

        std::thread::sleep(std::time::Duration::from_millis(50));

        (server, port, rx)
    }

    fn register(server: &McpServer) -> (i64, String) {
        let conv_id = 42;
        let token = server.register_token(conv_id);
        (conv_id, token)
    }

    async fn mcp_post(port: u16, token: &str, body: Value) -> reqwest::Response {
        reqwest::Client::new()
            .post(format!("http://127.0.0.1:{port}/mcp"))
            .header("Authorization", format!("Bearer {token}"))
            .json(&body)
            .send()
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn auth_rejects_bad_token() {
        let (_server, port, _rx) = setup();

        let resp = mcp_post(
            port,
            "999:fake-secret",
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize"}),
        )
        .await;

        assert_eq!(resp.status(), 401);
    }

    #[tokio::test]
    async fn initialize_and_tools_list() {
        let (server, port, _rx) = setup();
        let (_, token) = register(&server);

        let resp = mcp_post(
            port,
            &token,
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}),
        )
        .await;
        assert_eq!(resp.status(), 200);
        let body: Value = resp.json().await.unwrap();
        assert_eq!(body["result"]["serverInfo"]["name"], "ronna");

        let resp = mcp_post(
            port,
            &token,
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
        )
        .await;
        let body: Value = resp.json().await.unwrap();
        assert_eq!(body["result"]["tools"][0]["name"], "execute_code");
    }

    #[tokio::test]
    async fn tool_call_forwards_to_channel() {
        let (server, port, mut rx) = setup();
        let (conv_id, token) = register(&server);

        let resp = mcp_post(
            port,
            &token,
            json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "execute_code",
                    "arguments": { "code": "return 1 + 1" }
                }
            }),
        )
        .await;

        assert_eq!(resp.status(), 200);
        let body: Value = resp.json().await.unwrap();
        // MCP acknowledges — doesn't execute
        assert!(body["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("acknowledged"));

        // Request was forwarded to channel
        let request = rx.try_recv().unwrap();
        assert_eq!(request.conversation_id, conv_id);
        assert_eq!(request.code, "return 1 + 1");
    }

    #[tokio::test]
    async fn notification_returns_202() {
        let (server, port, _rx) = setup();
        let (_, token) = register(&server);

        let resp = mcp_post(
            port,
            &token,
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        )
        .await;

        assert_eq!(resp.status(), 202);
    }
}
