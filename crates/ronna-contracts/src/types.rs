//! Conversation-level wire primitives shared by the RPC method set and the
//! push event set. These types used to live inside the server core (`chat.rs`,
//! `llm/types.rs`, `agency/mod.rs`, `project/tracked.rs`); the core re-exports
//! them from their original paths, so this crate is their single definition —
//! one type, two vantage points (core logic and wire).

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Block types the frontend composer can produce.
/// The backend receives these, stores them relationally, and resolves
/// references (e.g. quote → actual text) when building LLM messages.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum InputBlock {
    Text {
        content: String,
    },
    Quote {
        #[ts(type = "number")]
        start_block_id: i64,
        #[ts(type = "number")]
        start_pos: i64,
        #[ts(type = "number")]
        end_block_id: i64,
        #[ts(type = "number")]
        end_pos: i64,
    },
}

/// The two verdicts an approval request can receive. Who denied is
/// structural — `system_reason` vs `user_reason` on the decision block —
/// never encoded in the verdict itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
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

/// Who owes a block's next move. "No ask at all" is `Option::None` from
/// `Agency::awaiting` — that makes the block invisible to every gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum Awaiting {
    /// A model turn is warranted (user text, tool results, harness messages).
    Model,
    /// The backend owes out-of-band work (an unresolved tool call, a pending request).
    System,
    /// A human owes a chat reply (an interactive call).
    User,
    /// A human owes an out-of-band UI action (an approval); parks exactly
    /// like `User`, the frontend additionally disables the chat box. (Named
    /// OutOfBand, not None: `Some(Awaiting::None)` reads as `Some(None)`.)
    OutOfBand,
}

/// Why the provider stopped emitting for this turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    EndTurn,
    ToolUse,
    MaxTokens,
    /// The provider's content filter halted the response (e.g. an OpenAI
    /// Responses `incomplete_details.reason == "content_filter"`).
    ContentFilter,
}

/// Token usage surfaced with a stream's completion.
#[derive(Debug, Clone, Serialize, TS)]
pub struct StreamUsage {
    pub input_tokens: u32,
    pub output_tokens: u32,
}

/// A project the user tracks in the sidebar. Wire type: it is both an RPC
/// parameter (`add_project`) and an RPC result (`list_projects`).
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct TrackedProject {
    pub id: String,
    pub name: String,
    #[ts(type = "string")]
    pub path: std::path::PathBuf,
}
