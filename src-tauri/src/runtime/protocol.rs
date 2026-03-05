use serde::{Deserialize, Serialize};

// --- Rust → Deno (written to stdin) ---

#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToRuntime {
    Execute {
        id: String,
        code: String,
    },
    ProxyResponse {
        id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        result: Option<serde_json::Value>,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
}

// --- Deno → Rust (read from stdout) ---

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FromRuntime {
    Result {
        id: String,
        ok: bool,
        #[serde(default)]
        value: serde_json::Value,
        #[serde(default)]
        error: Option<StructuredError>,
    },
    ProxyRequest {
        id: String,
        method: String,
        #[serde(default)]
        params: serde_json::Value,
    },
    Console {
        level: String,
        args: Vec<serde_json::Value>,
    },
}

#[derive(Debug, Clone, Deserialize)]
pub struct StructuredError {
    pub message: String,
    pub name: String,
}
