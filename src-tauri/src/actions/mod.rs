pub mod context;
pub mod executor;
pub mod file;
pub mod message;
pub mod schema;
pub mod shell;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", content = "params", rename_all = "snake_case")]
pub enum Action {
    ReadFile(file::ReadFile),
    WriteFile(file::WriteFile),
    ListFiles(file::ListFiles),
    SearchFiles(file::SearchFiles),
    ExecuteCommand(shell::ExecuteCommand),
    SendMessage(message::SendMessage),
    Broadcast(message::Broadcast),
    QueryContext(context::QueryContext),
    UpdateContext(context::UpdateContext),
    SearchContext(context::SearchContext),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ActionResult {
    Success { data: serde_json::Value },
    Error { code: String, message: String },
}

impl ActionResult {
    pub fn success(data: impl Serialize) -> Self {
        Self::Success {
            data: serde_json::to_value(data).unwrap_or(serde_json::Value::Null),
        }
    }

    pub fn error(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Error {
            code: code.into(),
            message: message.into(),
        }
    }
}
