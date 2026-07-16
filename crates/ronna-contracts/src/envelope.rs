//! The WebSocket envelope — one socket, two logical channels
//! (docs/client-server.md §4): RPC request/response with correlation ids, and
//! the ordered push stream.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::methods::RpcMethod;
use crate::push::BusEvent;

/// A client → server RPC request. The method+params enum is flattened, so the
/// frame is JSON-RPC-shaped: `{ "id": 7, "method": "...", "params": {...} }`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct RpcRequest {
    /// Client-chosen correlation id, echoed on the response (and on any
    /// `Progress` frames the method emits).
    #[ts(type = "number")]
    pub id: u64,
    #[serde(flatten)]
    #[ts(flatten)]
    pub call: RpcMethod,
}

/// Every server → client frame.
#[derive(Debug, Clone, Serialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ServerMessage {
    /// The answer to an [`RpcRequest`], correlated by `id`. Exactly one of
    /// `result`/`error` is present.
    ///
    /// `seq` is the push-bus sequence observed *before* the method ran: for a
    /// snapshot read, every push with seq ≤ this value is already reflected in
    /// `result`, so `subscribe_event_bus { after: seq }` continues gap-free
    /// from the snapshot (§4, snapshot + subscribe-from-cursor).
    Response {
        #[ts(type = "number")]
        id: u64,
        #[ts(type = "number")]
        seq: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        #[ts(type = "unknown", optional)]
        result: Option<serde_json::Value>,
        #[serde(skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        error: Option<RpcError>,
    },
    /// One event from the single ordered push bus. `seq` is globally
    /// monotonic — buffer order equals delivery order equals `seq` order for
    /// every client. `ts` is the server's nanosecond wall clock at publish.
    Push {
        #[ts(type = "number")]
        seq: u64,
        #[ts(type = "number")]
        ts: u64,
        event: BusEvent,
    },
    /// Interim progress from a long-running method (e.g. provider preflight),
    /// correlated to its request `id`. Always followed by a `Response`.
    Progress {
        #[ts(type = "number")]
        id: u64,
        message: String,
    },
}

/// A typed RPC failure.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct RpcError {
    pub code: RpcErrorCode,
    pub message: String,
}

/// Application errors are the strings the operation surface returns as
/// `Err(String)` — the same strings a Tauri command hands its caller.
impl From<String> for RpcError {
    fn from(message: String) -> Self {
        Self {
            code: RpcErrorCode::App,
            message,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum RpcErrorCode {
    /// The request frame could not be parsed against [`RpcMethod`].
    BadRequest,
    /// The method ran and failed — `message` carries the application error
    /// (the same string a Tauri command would return as `Err`).
    App,
    /// The server broke an internal invariant while handling the request.
    Internal,
}
