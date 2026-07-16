use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const SYSTEM_PROMPT: &str = "\
You are a helpful assistant inside Ronna Lightspeed, a desktop AI application. \
Respond concisely and directly.";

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

#[derive(Debug, Clone, Serialize)]
pub struct Conversation {
    pub id: i64,
    pub parent_id: Option<i64>,
    pub title: Option<String>,
    pub model: ConversationModel,
    pub search_provider_key: Option<String>,
    /// Selected reasoning level, or None to defer to the provider's own
    /// default. Set at create/fork like the model.
    pub reasoning: Option<crate::llm::types::ReasoningLevel>,
    pub created_at: String,
}

// --- Role ---

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    User,
    Assistant,
    System,
    Tool,
}

impl Role {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Assistant => "assistant",
            Self::System => "system",
            Self::Tool => "tool",
        }
    }
}

// --- Blocks ---

/// A block is the primary conversational unit. Each block carries its own
/// role and belongs to one or more conversations via the junction table.
/// The `block_type` field is the DB block_type string (text, streaming,
/// quote, code, tool_call, tool_result, thinking, status).
/// The `fields` map carries the type-specific payload — serialized flat
/// alongside id/role/block_type/created_at.
#[derive(Debug, Clone)]
pub struct Block {
    pub id: i64,
    pub role: Option<Role>,
    pub block_type: String,
    pub created_at: String,
    pub fields: serde_json::Map<String, Value>,
}

impl Serialize for Block {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("id", &self.id)?;
        if let Some(role) = &self.role {
            map.serialize_entry("role", role)?;
        }
        map.serialize_entry("type", &self.block_type)?;
        map.serialize_entry("created_at", &self.created_at)?;
        for (k, v) in &self.fields {
            map.serialize_entry(k, v)?;
        }
        map.end()
    }
}

/// Concatenate text content from a slice of blocks.
pub fn text_content(blocks: &[Block]) -> String {
    let mut out = String::new();
    for block in blocks {
        match block.block_type.as_str() {
            "text" | "streaming" | "code" | "thinking" | "tool_result" => {
                if let Some(Value::String(s)) = block.fields.get("content") {
                    out.push_str(s);
                }
            }
            _ => {}
        }
    }
    out
}

// --- Input blocks + event bus events (wire types, defined in ronna-contracts) ---

// The composer input, the bus event set, the approval verdict, and the stream
// usage summary are wire types: they cross the client boundary verbatim (push
// bus + RPC params). Their single definition lives in `ronna_contracts`
// (docs/client-server.md §3 — the one wire boundary, TypeScript generated from
// it); the core re-exports them here so every internal path keeps its
// original vantage point.
pub use ronna_contracts::{ApprovalChoice, BusEvent, InputBlock, StreamUsage};

/// The outcome of a tool call, as stored in the DB.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ToolCallResult {
    Success { content: String },
    Error { error: String },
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
        start_block_id: i64,
        start_pos: i64,
        end_block_id: i64,
        end_pos: i64,
        text: String,
    },
}

// --- Forking ---

#[derive(Debug, Clone, Serialize)]
pub struct BranchPoint {
    pub block_id: i64,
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
    /// Reasoning levels the model accepts. Transport-only: carried by the
    /// live `list_all_models` path, left empty on the persisted recents/
    /// frequents path (capability is live, version-dependent — never stored).
    #[serde(default, skip_serializing_if = "crate::llm::types::ReasoningCapability::is_empty")]
    pub reasoning: crate::llm::types::ReasoningCapability,
}
