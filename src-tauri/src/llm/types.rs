use std::pin::Pin;

use futures::Stream;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub type EventStream = Pin<Box<dyn Stream<Item = Result<StreamEvent, LlmError>> + Send>>;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompletionRequest {
    pub model: String,
    pub messages: Vec<Message>,
    #[serde(default)]
    pub tools: Vec<ToolDefinition>,
    pub max_tokens: Option<u32>,
    #[serde(default)]
    pub temperature: Option<f32>,
    #[serde(default)]
    pub stream: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompletionResponse {
    pub content: Vec<ContentPart>,
    pub usage: Usage,
    pub stop_reason: StopReason,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    pub content: MessageContent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    System,
    User,
    Assistant,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MessageContent {
    Text(String),
    Parts(Vec<ContentPart>),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentPart {
    Text {
        text: String,
    },
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    ToolResult {
        tool_use_id: String,
        content: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    EndTurn,
    ToolUse,
    MaxTokens,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: u32,
    pub output_tokens: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StreamEvent {
    Connected,
    /// Provider-specific progress label shown as a subtitle in the UI.
    ProviderStatus { label: String },
    /// A new text content block has started. Creates a new block in the DB.
    TextBlockStart,
    TextDelta { text: String },
    /// Complete final text — replaces (not appends) the message content in the DB.
    /// Used for data integrity after streaming is done and the user can already type.
    TextFinal { text: String },
    /// A new thinking content block has started.
    ThinkingStart,
    ThinkingDelta { text: String },
    ThinkingEnd,
    ToolUseStart { id: String, name: String },
    ToolUseInputDelta { json: String },
    ToolUseEnd,
    MessageEnd { usage: Usage, stop_reason: StopReason },
    /// Final content from the `assistant` event — structured per-block content
    /// for data integrity persist of all block types (thinking + text).
    ContentFinal { blocks: Vec<FinalContentBlock> },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FinalContentBlock {
    Text { text: String },
    Thinking { text: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelInfo {
    pub id: String,
    pub name: String,
    pub vendor: String,
}

// ─── Provider bus events ──────────────────────────────────────────────────────

/// Typed events that flow on the dedicated provider bus.
/// Both directions share the same enum — conversation actors emit
/// `BlocksReady`/`Interrupt`, provider actors emit `Stream`/`StreamError`.
#[derive(Debug, Clone)]
pub enum ProviderEvent {
    /// Unanswered blocks exist — provider should read DB and respond.
    BlocksReady { conversation_id: i64 },
    /// Cancel the active stream for this conversation.
    Interrupt { conversation_id: i64 },
    /// A single streaming event from the provider.
    Stream { conversation_id: i64, event: StreamEvent },
    /// Provider-side error (stringified — LlmError isn't Clone).
    StreamError { conversation_id: i64, error: String },
    /// The provider stream has fully closed (EventStream yielded None or errored out).
    /// Distinct from `StreamDone` (which fires per-turn on MessageEnd) — this fires
    /// once when `run_stream` exits, meaning the provider has nothing more to say.
    StreamClosed { conversation_id: i64 },
}

impl ProviderEvent {
    pub fn conversation_id(&self) -> i64 {
        match self {
            Self::BlocksReady { conversation_id }
            | Self::Interrupt { conversation_id }
            | Self::Stream { conversation_id, .. }
            | Self::StreamError { conversation_id, .. }
            | Self::StreamClosed { conversation_id } => *conversation_id,
        }
    }
}

// ──────────────────────────────────────────────────────────────────────────────

#[derive(Debug, thiserror::Error)]
pub enum LlmError {
    #[error("http error: {0}")]
    Http(#[from] reqwest::Error),

    #[error("api error {status}: {message}")]
    Api { status: u16, message: String },

    #[error("json parse error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("stream error: {0}")]
    Stream(String),

    #[error("missing api key for provider: {0}")]
    MissingKey(String),

    #[error("config error: {0}")]
    Config(String),
}
