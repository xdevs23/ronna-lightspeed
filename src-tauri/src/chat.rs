use serde::{Deserialize, Serialize};

// --- Conversation ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConversationModel {
    pub id: i64,
    pub external_id: String,
    pub display_name: String,
    pub vendor: String,
    pub provider_id: String,
    pub provider_name: String,
}

/// Why a turn ended. Carried on `BusEvent::TurnFinished`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnOutcome {
    Complete,
    ToolUse,
    MaxTokens,
    Interrupted,
    Error(String),
}

#[derive(Debug, Clone, Serialize)]
pub struct Conversation {
    pub id: i64,
    pub parent_id: Option<i64>,
    pub title: Option<String>,
    pub title_volatile: bool,
    pub model: ConversationModel,
    pub created_at: String,
}

// --- Messages ---

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageRole {
    User,
    Assistant,
    System,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageStatus {
    // User message lifecycle
    Staged,
    Sending,
    Sent,
    // Assistant message lifecycle
    Created,
    WaitingForResponse,
    ReceivingResponse,
    Complete,
}

#[derive(Debug, Clone, Serialize)]
pub struct ChatMessage {
    pub id: i64,
    pub role: MessageRole,
    pub status: MessageStatus,
    pub progress_status: Option<String>,
    pub progress_subtitle: Option<String>,
    pub stop_reason: Option<String>,
    pub blocks: Vec<Block>,
    pub created_at: String,
}

// --- Blocks ---

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Block {
    Text {
        id: i64,
        content: String,
    },
    Quote {
        id: i64,
        quoted_message_id: i64,
        substring_start: i64,
        substring_end: i64,
        text: String,
    },
    Code {
        id: i64,
        language: Option<String>,
        content: String,
    },
    ToolCall {
        id: i64,
        tool_call_id: String,
        name: String,
        input: String,
    },
    ToolResult {
        id: i64,
        tool_call_id: String,
        content: String,
    },
    Thinking {
        id: i64,
        title: Option<String>,
        content: String,
    },
}

impl ChatMessage {
    /// Concatenate all text blocks into a single string.
    /// Convenience for the transition period and for display purposes.
    pub fn text_content(&self) -> String {
        let mut out = String::new();
        for block in &self.blocks {
            match block {
                Block::Text { content, .. } => out.push_str(content),
                Block::Code { content, .. } => out.push_str(content),
                Block::Thinking { content, .. } => {
                    out.push_str(content);
                }
                Block::ToolResult { content, .. } => out.push_str(content),
                _ => {}
            }
        }
        out
    }
}

impl MessageRole {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Assistant => "assistant",
            Self::System => "system",
        }
    }
}

// --- Input blocks (from frontend composer) ---

/// Block types the frontend composer can produce.
/// The backend receives these, stores them relationally, and resolves
/// references (e.g. quote → actual text) when building LLM messages.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum InputBlock {
    Text {
        content: String,
    },
    Quote {
        quoted_message_id: i64,
        substring_start: i64,
        substring_end: i64,
    },
}

// --- Event bus events ---

#[derive(Debug, Clone, Serialize)]
pub struct StreamUsage {
    pub input_tokens: u32,
    pub output_tokens: u32,
}

#[derive(Debug, Clone, Serialize, strum::IntoStaticStr)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BusEvent {
    MessageCreated {
        conversation_id: i64,
        message_id: i64,
    },
    MessageStatus {
        conversation_id: i64,
        message_id: i64,
        status: MessageStatus,
    },
    TitleUpdated {
        conversation_id: i64,
        title: String,
    },
    TextDelta {
        conversation_id: i64,
        message_id: i64,
        text: String,
    },
    StreamDone {
        conversation_id: i64,
        message_id: i64,
        usage: Option<StreamUsage>,
    },
    StreamError {
        conversation_id: i64,
        error: String,
    },
    ThinkingBlockStart {
        conversation_id: i64,
        message_id: i64,
    },
    ThinkingDelta {
        conversation_id: i64,
        message_id: i64,
        text: String,
    },
    ThinkingBlockDone {
        conversation_id: i64,
        message_id: i64,
    },
    TextBlockStart {
        conversation_id: i64,
        message_id: i64,
    },
    ToolCallReceived {
        conversation_id: i64,
        tool_call_id: String,
        name: String,
        input: String,
    },
    /// Data-plane notification: blocks on a message changed in the DB.
    /// Frontend re-fetches the message's blocks.
    BlocksChanged {
        conversation_id: i64,
        message_id: i64,
    },
    // ─── Intent events (IPC → reactor) ─────────────────────────────────

    DraftPromoted {
        conversation_id: i64,
    },
    MessageAppended {
        conversation_id: i64,
        blocks: Vec<InputBlock>,
    },
    InterruptRequested {
        conversation_id: i64,
    },
    UnlatchRequested {
        conversation_id: i64,
    },
    UnlatchAll {},

    // ─── Lattice events (reactive pipeline) ───────────────────────────

    TurnRequested {
        conversation_id: i64,
    },
    TurnFinished {
        conversation_id: i64,
        outcome: TurnOutcome,
    },
}

impl BusEvent {
    /// Extract the conversation_id for routing. Returns `None` for global events.
    pub fn conversation_id(&self) -> Option<i64> {
        match self {
            Self::MessageCreated { conversation_id, .. }
            | Self::MessageStatus { conversation_id, .. }
            | Self::TitleUpdated { conversation_id, .. }
            | Self::TextDelta { conversation_id, .. }
            | Self::StreamDone { conversation_id, .. }
            | Self::StreamError { conversation_id, .. }
            | Self::ThinkingBlockStart { conversation_id, .. }
            | Self::ThinkingDelta { conversation_id, .. }
            | Self::ThinkingBlockDone { conversation_id, .. }
            | Self::TextBlockStart { conversation_id, .. }
            | Self::ToolCallReceived { conversation_id, .. }
            | Self::BlocksChanged { conversation_id, .. }
            | Self::DraftPromoted { conversation_id, .. }
            | Self::MessageAppended { conversation_id, .. }
            | Self::InterruptRequested { conversation_id, .. }
            | Self::UnlatchRequested { conversation_id, .. }
            | Self::TurnRequested { conversation_id, .. }
            | Self::TurnFinished { conversation_id, .. } => Some(*conversation_id),

            Self::UnlatchAll { .. } => None,
        }
    }
}

// --- Draft blocks (from DB, returned to frontend with resolved content) ---

/// Block types stored in the draft tables. On load, quote blocks include
/// the resolved quoted text so the frontend can reconstruct the composer
/// without extra round trips.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DraftBlock {
    Text {
        content: String,
    },
    Quote {
        quoted_message_id: i64,
        substring_start: i64,
        substring_end: i64,
        text: String,
    },
}

// --- Forking ---

#[derive(Debug, Clone, Serialize)]
pub struct BranchPoint {
    pub message_id: i64,
    pub branch_count: i64,
}

// --- Model picker ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelEntry {
    pub id: Option<i64>,
    pub external_id: String,
    pub display_name: String,
    pub vendor: String,
    pub provider_id: String,
    pub provider_name: String,
}
