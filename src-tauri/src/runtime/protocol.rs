use serde::{Deserialize, Serialize};
use serde_json::Value;

// ---------------------------------------------------------------------------
// JSON-RPC 2.0 message types
//
// Both Rust and Deno speak the same protocol. Either side can send requests,
// responses, and notifications over the stdin/stdout NDJSON transport.
// ---------------------------------------------------------------------------

/// An outbound JSON-RPC 2.0 request (has `id`, expects a response).
#[derive(Debug, Serialize)]
pub struct JsonRpcRequest {
    pub jsonrpc: &'static str,
    pub id: u64,
    pub method: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
}

impl JsonRpcRequest {
    pub fn new(id: u64, method: impl Into<String>, params: Option<Value>) -> Self {
        Self { jsonrpc: "2.0", id, method: method.into(), params }
    }
}

/// An outbound JSON-RPC 2.0 notification (no `id`, fire-and-forget).
#[derive(Debug, Serialize)]
pub struct JsonRpcNotification {
    pub jsonrpc: &'static str,
    pub method: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
}

impl JsonRpcNotification {
    pub fn new(method: impl Into<String>, params: Option<Value>) -> Self {
        Self { jsonrpc: "2.0", method: method.into(), params }
    }
}

/// An outbound JSON-RPC 2.0 success response.
#[derive(Debug, Serialize)]
pub struct JsonRpcResponse {
    pub jsonrpc: &'static str,
    pub id: u64,
    pub result: Value,
}

impl JsonRpcResponse {
    pub fn new(id: u64, result: Value) -> Self {
        Self { jsonrpc: "2.0", id, result }
    }
}

/// An outbound JSON-RPC 2.0 error response.
#[derive(Debug, Serialize)]
pub struct JsonRpcErrorResponse {
    pub jsonrpc: &'static str,
    pub id: u64,
    pub error: JsonRpcError,
}

impl JsonRpcErrorResponse {
    pub fn new(id: u64, code: i64, message: impl Into<String>, data: Option<Value>) -> Self {
        Self {
            jsonrpc: "2.0",
            id,
            error: JsonRpcError { code, message: message.into(), data },
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcError {
    pub code: i64,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

// Standard JSON-RPC error codes
pub const PARSE_ERROR: i64 = -32700;
pub const INVALID_REQUEST: i64 = -32600;
pub const METHOD_NOT_FOUND: i64 = -32601;
pub const INTERNAL_ERROR: i64 = -32603;

// Application-defined error codes (must be outside -32000..-32099)
pub const EXECUTION_ERROR: i64 = -1;

// ---------------------------------------------------------------------------
// Inbound message parsing
//
// A single inbound line can be a request, response, or notification.
// We parse into a unified enum since both Rust and Deno send all three.
// ---------------------------------------------------------------------------

/// A parsed inbound JSON-RPC 2.0 message from either side.
#[derive(Debug)]
pub enum InboundMessage {
    /// A request (has `id` and `method`) — expects a response.
    Request {
        id: u64,
        method: String,
        params: Value,
    },
    /// A success response to a previously sent request.
    Response {
        id: u64,
        result: Value,
    },
    /// An error response to a previously sent request.
    ErrorResponse {
        id: u64,
        error: JsonRpcError,
    },
    /// A notification (has `method` but no `id`) — fire-and-forget.
    Notification {
        method: String,
        params: Value,
    },
}

impl InboundMessage {
    /// Parse a JSON-RPC 2.0 message from a JSON value.
    pub fn parse(value: Value) -> Result<Self, String> {
        let obj = value.as_object().ok_or("expected JSON object")?;

        let has_id = obj.contains_key("id");
        let has_method = obj.contains_key("method");
        let has_result = obj.contains_key("result");
        let has_error = obj.contains_key("error");

        match (has_id, has_method, has_result, has_error) {
            // Request: has id + method
            (true, true, _, _) => {
                let id = parse_id(obj.get("id"))?;
                let method = obj.get("method")
                    .and_then(|v| v.as_str())
                    .ok_or("method must be a string")?
                    .to_string();
                let params = obj.get("params").cloned().unwrap_or(Value::Null);
                Ok(InboundMessage::Request { id, method, params })
            }
            // Error response: has id + error (check before result)
            (true, false, _, true) => {
                let id = parse_id(obj.get("id"))?;
                let error: JsonRpcError = serde_json::from_value(
                    obj.get("error").cloned().unwrap_or(Value::Null),
                ).map_err(|e| format!("invalid error object: {e}"))?;
                Ok(InboundMessage::ErrorResponse { id, error })
            }
            // Success response: has id + result
            (true, false, true, _) => {
                let id = parse_id(obj.get("id"))?;
                let result = obj.get("result").cloned().unwrap_or(Value::Null);
                Ok(InboundMessage::Response { id, result })
            }
            // Notification: has method, no id
            (false, true, _, _) => {
                let method = obj.get("method")
                    .and_then(|v| v.as_str())
                    .ok_or("method must be a string")?
                    .to_string();
                let params = obj.get("params").cloned().unwrap_or(Value::Null);
                Ok(InboundMessage::Notification { method, params })
            }
            _ => Err(format!("invalid JSON-RPC message: {obj:?}")),
        }
    }
}

fn parse_id(value: Option<&Value>) -> Result<u64, String> {
    match value {
        Some(Value::Number(n)) => n.as_u64().ok_or_else(|| format!("id must be a positive integer, got {n}")),
        Some(other) => Err(format!("id must be a number, got {other}")),
        None => Err("missing id".into()),
    }
}

// ---------------------------------------------------------------------------
// Structured error from Deno exceptions (preserved for result parsing)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StructuredError {
    pub name: String,
    pub message: String,
    pub line: Option<u32>,
    pub column: Option<u32>,
}
