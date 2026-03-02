use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use dashmap::DashMap;
use serde_json::{json, Value};
use tracing::{info, warn};

use crate::chat::BusEvent;
use crate::turns::EventBus;

// --- MCP server ---

const SERVER_NAME: &str = "ronna";

pub struct McpServer {
    tokens: DashMap<String, i64>,
    /// MCP-prefixed name → canonical tool name (e.g. "mcp__ronna__execute_code" → "execute_code")
    tool_aliases: HashMap<String, String>,
    bus: Arc<EventBus>,
    port: u16,
}

impl McpServer {
    /// Bind synchronously to get an OS-assigned port. Call `spawn` to start serving.
    ///
    /// `tool_names` are the canonical tool names from the ToolRegistry.
    /// The alias map is built automatically: `mcp__ronna__<name>` → `<name>`.
    pub fn bind(
        tool_names: impl Iterator<Item = impl AsRef<str>>,
        bus: Arc<EventBus>,
    ) -> std::io::Result<(Arc<Self>, std::net::TcpListener)> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        listener.set_nonblocking(true)?;

        info!(port, "MCP server bound");

        let tool_aliases = tool_names
            .map(|name| {
                let name = name.as_ref().to_string();
                let prefixed = format!("mcp__{SERVER_NAME}__{name}");
                (prefixed, name)
            })
            .collect();

        let server = Arc::new(Self {
            tokens: DashMap::new(),
            tool_aliases,
            bus,
            port,
        });

        Ok((server, listener))
    }

    /// Resolve an MCP-prefixed tool name to its canonical form.
    /// Returns the canonical name if known, or the original name unchanged.
    pub fn canonical_tool_name<'a>(&'a self, name: &'a str) -> &'a str {
        self.tool_aliases
            .get(name)
            .map(|s| s.as_str())
            .unwrap_or(name)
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

    /// The MCP-prefixed tool names (e.g. `mcp__ronna__execute_code`),
    /// comma-joined for CLI `--tools` / `--allowedTools` flags.
    pub fn prefixed_tool_names(&self) -> String {
        self.tool_aliases.keys().cloned().collect::<Vec<_>>().join(",")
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
    let raw_name = match params["name"].as_str() {
        Some(n) => n,
        None => return rpc_err(id, -32602, "missing tool name"),
    };

    let name = server.canonical_tool_name(raw_name);
    let tool_call_id = params["_meta"]["progressToken"]
        .as_str()
        .or_else(|| params["callId"].as_str())
        .unwrap_or("")
        .to_string();
    let input = params["arguments"].to_string();

    info!(name, conversation_id, "MCP tool call received");

    server.bus.send(BusEvent::ToolCallReceived {
        conversation_id,
        tool_call_id,
        name: name.to_owned(),
        input,
    });

    tool_result_text(id, "Tool call submitted asynchronously. Result will be delivered as a message soon. Just relax, and it'll come on its own! Wait for the result before responding to the user or do something else while you wait.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn setup() -> (Arc<McpServer>, u16) {
        let bus = Arc::new(EventBus::new());
        let (server, listener) = McpServer::bind(["execute_code"].into_iter(), bus).unwrap();
        let port = server.port();
        server.spawn(listener);

        std::thread::sleep(std::time::Duration::from_millis(50));

        (server, port)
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
        let (_server, port) = setup();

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
        let (server, port) = setup();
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
    async fn notification_returns_202() {
        let (server, port) = setup();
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
