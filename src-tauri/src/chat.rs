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

// --- Input blocks (from frontend composer) ---

/// Block types the frontend composer can produce.
/// The backend receives these, stores them relationally, and resolves
/// references (e.g. quote → actual text) when building LLM messages.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum InputBlock {
    Text {
        content: String,
    },
    Quote {
        start_block_id: i64,
        start_pos: i64,
        end_block_id: i64,
        end_pos: i64,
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
    ConversationCreated {
        conversation_id: i64,
    },
    TitleUpdated {
        conversation_id: i64,
        title: String,
    },

    // ─── Streaming plane (ephemeral, not persisted) ───────────────────

    /// Ephemeral status update for the frontend.
    /// An empty label signals "content is flowing" (clear the label).
    StreamStatus {
        conversation_id: i64,
        label: String,
        subtitle: Option<String>,
    },
    StreamDone {
        conversation_id: i64,
        usage: Option<StreamUsage>,
        stop_reason: Option<crate::llm::types::StopReason>,
    },
    StreamError {
        conversation_id: i64,
        error: String,
    },
    /// The provider stream has fully closed. Distinct from StreamDone
    /// (which fires per-turn) — this fires once when the stream exits.
    StreamClosed {
        conversation_id: i64,
    },

    // ─── Data plane (DB state → frontend re-fetch) ───────────────────

    /// A block changed in the DB. Frontend re-fetches the block.
    BlocksChanged {
        conversation_id: i64,
        block_id: i64,
    },

    // ─── Intent events (IPC → reactor) ───────────────────────────────

    DraftPromoted {
        conversation_id: i64,
    },
    BlocksAppended {
        conversation_id: i64,
        blocks: Vec<InputBlock>,
    },
    ToolCallReceived {
        conversation_id: i64,
        tool_call_id: String,
        name: String,
        input: String,
    },
    /// The human's verdict on an approval request block. The conversation
    /// actor validates the request and appends the decision block; the
    /// redispatch walk picks up an approved route on the next tick.
    ApprovalSubmitted {
        conversation_id: i64,
        request_block_id: i64,
        decision: ApprovalChoice,
        system_reason: Option<String>,
        user_reason: Option<String>,
    },
    /// A tool call awaits execution. Carries IDs, never payloads-as-truth:
    /// the consumer re-reads the ledger and acts iff no result exists yet.
    /// Re-emitted on every re-drive of the unresolved call, so a dropped
    /// event is harmless.
    ToolCallReady {
        conversation_id: i64,
        tool_call_id: String,
    },
    /// A metadata request awaits fulfillment. Same wakeup contract as
    /// `ToolCallReady`: IDs only, never payloads-as-truth — the fulfillment
    /// subsystem re-reads the metadata ledger and acts iff the request is
    /// still unanswered. Re-emitted on every re-drive of the unsettled
    /// request, so a dropped event is harmless.
    MetadataRequestReady {
        conversation_id: i64,
        request_id: i64,
    },
    InterruptRequested {
        conversation_id: i64,
    },
    UnlatchRequested {
        conversation_id: i64,
    },
    UnlatchAll {},

    // ─── State plane (backend state → frontend) ─────────────────────

    /// Conversation state changed. Frontend derives stop-button visibility
    /// and other UI state from these flags. `awaiting` is the frontier
    /// block's own ask (docs/block-agency.md §2) — `out_of_band` is the
    /// signal to disable the chat box, distinct from `user`.
    ConversationState {
        conversation_id: i64,
        latched: bool,
        work_due: bool,
        awaiting: Option<crate::agency::Awaiting>,
    },

    // ─── Settings plane (global notifications) ───────────────────

    /// Model provider instances changed (saved/deleted).
    /// Frontend reloads provider list. Backend reactors rebuild
    /// virtual search providers.
    /// The `conversations` table changed (insert/update/delete).
     /// Frontend re-fetches the conversation list.
    ConversationsChanged {},

    ProvidersChanged {},

    /// Search provider list changed (dedicated saved/deleted, or
    /// virtual providers rebuilt after ProvidersChanged).
    /// Frontend reloads search provider list.
    SearchProvidersChanged {},

    /// Provider requested a dialog to be shown.
    /// Frontend looks up the registered dialog for this provider_type and dialog name.
    ShowProviderDialog {
        provider_id: String,
        provider_type: String,
        dialog: String,
    },
}

/// The outcome of a tool call, as stored in the DB.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ToolCallResult {
    Success { content: String },
    Error { error: String },
}

/// The two verdicts an approval request can receive. Who denied is
/// structural — `system_reason` vs `user_reason` on the decision block —
/// never encoded in the verdict itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalChoice {
    Approved,
    Denied,
}

impl ApprovalChoice {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Approved => "approved",
            Self::Denied => "denied",
        }
    }
}

impl BusEvent {
    /// Extract the conversation_id for routing. Returns `None` for global events.
    pub fn conversation_id(&self) -> Option<i64> {
        match self {
            Self::ConversationCreated { conversation_id, .. }
            | Self::TitleUpdated { conversation_id, .. }
            | Self::StreamStatus { conversation_id, .. }
            | Self::StreamDone { conversation_id, .. }
            | Self::StreamError { conversation_id, .. }
            | Self::StreamClosed { conversation_id, .. }
            | Self::BlocksChanged { conversation_id, .. }
            | Self::DraftPromoted { conversation_id, .. }
            | Self::BlocksAppended { conversation_id, .. }
            | Self::ToolCallReceived { conversation_id, .. }
            | Self::ApprovalSubmitted { conversation_id, .. }
            | Self::ToolCallReady { conversation_id, .. }
            | Self::MetadataRequestReady { conversation_id, .. }
            | Self::InterruptRequested { conversation_id, .. }
            | Self::UnlatchRequested { conversation_id, .. }
            | Self::ConversationState { conversation_id, .. } => Some(*conversation_id),

            Self::UnlatchAll { .. }
            | Self::ConversationsChanged { .. }
            | Self::ProvidersChanged { .. }
            | Self::SearchProvidersChanged { .. }
            | Self::ShowProviderDialog { .. } => None,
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
