//! Block agency — every block kind answers one small uniform interface:
//! *who owes my next move? do my own work; am I done?* The orchestration
//! machinery drives these hooks blindly and never branches on a block type;
//! behavior lives ON the block kind, in its own module. Governed by
//! docs/block-agency.md.

use std::sync::Arc;

use serde_json::Value;

use crate::chat::Block;
use crate::store::{Store, StoreError};
use crate::turns::EventBus;

mod approval_decision;
mod approval_request;
mod code;
mod date_marker;
mod metadata_title_request;
mod metadata_title_response;
mod projection;
mod quote;
pub mod ratchet;
mod records;
pub mod redispatch;
mod system_prompt;
mod text;
mod thinking;
mod tool_call;
mod tool_error;
mod tool_result;

pub use approval_decision::{ApprovalDecision, denial_error_text};
pub use approval_request::ApprovalRequest;
pub use code::Code;
pub use date_marker::DateMarker;
pub use metadata_title_request::MetadataTitleRequest;
pub use metadata_title_response::MetadataTitleResponse;
pub use projection::Projection;
pub use quote::Quote;
pub use records::{
    SearchComplete, SearchResult, Status, Streaming, StreamingThinking, StreamingToolCall,
    ToolActivity, Unknown,
};
pub use system_prompt::SystemPrompt;
pub use text::Text;
pub use thinking::Thinking;
pub use tool_call::ToolCall;
pub use tool_error::ToolError;
pub use tool_result::ToolResult;

/// Who owes a block's next move. "No ask at all" is `Option::None` from
/// [`Agency::awaiting`] — that makes the block invisible to every gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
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

/// The outcome of vetting a block before [`Agency::run`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GateDecision {
    Proceed,
    Refuse { reason: String },
    Defer,
}

/// The blind collaborators every agency hook may need — the store handle and
/// the event bus, never a domain service. A block that needs a subsystem
/// emits an event; the subsystem that owns the collaborator acts.
#[derive(Clone)]
pub struct AgencyCtx {
    pub conversation_id: i64,
    pub store: Store,
    pub bus: Arc<EventBus>,
}

/// One trait, implemented by every block kind, all hooks defaulting inert.
/// `BlockKind` is a closed enum, so the async hooks are native `async fn`
/// (static dispatch, in-crate consumers only — no dyn use, no `async_trait`).
#[allow(async_fn_in_trait)]
pub trait Agency {
    /// Who owes the next move, by this block's nature. Default: no ask.
    fn awaiting(&self) -> Option<Awaiting> {
        None
    }

    /// Vet this block before `run()`. Refuse → an error block is recorded,
    /// `run()` is skipped, the model re-plans. Defer → the gate has already
    /// parked out-of-band clearance and `run()` is skipped; the deferred body
    /// resumes via the redispatch walk.
    ///
    /// Not currently invoked by the ratchet: the active gating seam is the
    /// TOOL-DEFINITION gate at the runner chokepoint (docs/block-agency.md
    /// §7), which owns the tool registry. This hook exists for blocks whose
    /// vetting is answerable from `(store, bus)` alone.
    async fn gate(&self, _ctx: &AgencyCtx) -> GateDecision {
        GateDecision::Proceed
    }

    /// Do this block's OWN work and report doneness. true = complete, the
    /// cursor may advance past me. false = still owed, park the cursor here,
    /// re-drive next tick. A block returning false MUST be safe to re-run —
    /// the cursor re-drives it, inclusively on resume.
    async fn run(&self, _ctx: &AgencyCtx) -> Result<bool, StoreError> {
        Ok(true)
    }

    /// Deferred-work routing: the block id to route the redispatch walk to
    /// next, or None to stop. Pure routing off this block's own recorded
    /// data; returning None once nothing is left to do IS the walk's
    /// idempotency guard.
    fn post_gate_id(&self, _ledger: &[Block]) -> Option<i64> {
        None
    }

    /// The deferred work itself, run when the walk unwinds to this block.
    async fn run_post_gate(&self, _ctx: &AgencyCtx) -> Result<(), StoreError> {
        Ok(())
    }
}

/// The typed block layer: one closed variant per stored block type, each
/// variant carrying what its agency reads. Adding a kind = adding a variant
/// + a module; the compiler enforces completeness.
#[derive(Debug, Clone)]
pub enum BlockKind {
    Text(Text),
    Quote(Quote),
    Code(Code),
    Thinking(Thinking),
    ToolCall(ToolCall),
    ToolResult(ToolResult),
    ToolError(ToolError),
    Status(Status),
    SystemPrompt(SystemPrompt),
    Streaming(Streaming),
    StreamingThinking(StreamingThinking),
    StreamingToolCall(StreamingToolCall),
    ToolActivity(ToolActivity),
    SearchResult(SearchResult),
    SearchComplete(SearchComplete),
    ApprovalRequest(ApprovalRequest),
    ApprovalDecision(ApprovalDecision),
    DateMarker(DateMarker),
    MetadataTitleRequest(MetadataTitleRequest),
    MetadataTitleResponse(MetadataTitleResponse),
    /// A block type this build does not know — fully inert, so an old build
    /// reading a newer ledger fails safe instead of misinterpreting.
    Unknown(Unknown),
}

impl BlockKind {
    pub fn from_block(block: &Block) -> Self {
        match block.block_type.as_str() {
            "text" => Self::Text(Text::parse(block)),
            "quote" => Self::Quote(Quote::parse(block)),
            "code" => Self::Code(Code::parse(block)),
            "thinking" => Self::Thinking(Thinking::parse(block)),
            "tool_call" => Self::ToolCall(ToolCall::parse(block)),
            "tool_result" => Self::ToolResult(ToolResult::parse(block)),
            "tool_error" => Self::ToolError(ToolError::parse(block)),
            "status" => Self::Status(Status::parse(block)),
            "system_prompt" => Self::SystemPrompt(SystemPrompt::parse(block)),
            "streaming" => Self::Streaming(Streaming),
            "streaming_thinking" => Self::StreamingThinking(StreamingThinking),
            "streaming_tool_call" => Self::StreamingToolCall(StreamingToolCall),
            "tool_activity" => Self::ToolActivity(ToolActivity::parse(block)),
            "search_result" => Self::SearchResult(SearchResult::parse(block)),
            "search_complete" => Self::SearchComplete(SearchComplete::parse(block)),
            "approval_request" => Self::ApprovalRequest(ApprovalRequest::parse(block)),
            "approval_decision" => Self::ApprovalDecision(ApprovalDecision::parse(block)),
            "date_marker" => Self::DateMarker(DateMarker::parse(block)),
            "title_request" => Self::MetadataTitleRequest(MetadataTitleRequest::parse(block)),
            "title_response" => Self::MetadataTitleResponse(MetadataTitleResponse),
            other => {
                tracing::warn!(block_id = block.id, block_type = other, "unknown block_type — inert agency");
                Self::Unknown(Unknown::parse(block))
            }
        }
    }
}

/// Pure per-variant dispatch — zero logic at the dispatch site, ever.
macro_rules! dispatch {
    ($self:ident, $kind:ident => $call:expr) => {
        match $self {
            BlockKind::Text($kind) => $call,
            BlockKind::Quote($kind) => $call,
            BlockKind::Code($kind) => $call,
            BlockKind::Thinking($kind) => $call,
            BlockKind::ToolCall($kind) => $call,
            BlockKind::ToolResult($kind) => $call,
            BlockKind::ToolError($kind) => $call,
            BlockKind::Status($kind) => $call,
            BlockKind::SystemPrompt($kind) => $call,
            BlockKind::Streaming($kind) => $call,
            BlockKind::StreamingThinking($kind) => $call,
            BlockKind::StreamingToolCall($kind) => $call,
            BlockKind::ToolActivity($kind) => $call,
            BlockKind::SearchResult($kind) => $call,
            BlockKind::SearchComplete($kind) => $call,
            BlockKind::ApprovalRequest($kind) => $call,
            BlockKind::ApprovalDecision($kind) => $call,
            BlockKind::DateMarker($kind) => $call,
            BlockKind::MetadataTitleRequest($kind) => $call,
            BlockKind::MetadataTitleResponse($kind) => $call,
            BlockKind::Unknown($kind) => $call,
        }
    };
}

impl Agency for BlockKind {
    fn awaiting(&self) -> Option<Awaiting> {
        dispatch!(self, kind => kind.awaiting())
    }

    async fn gate(&self, ctx: &AgencyCtx) -> GateDecision {
        dispatch!(self, kind => kind.gate(ctx).await)
    }

    async fn run(&self, ctx: &AgencyCtx) -> Result<bool, StoreError> {
        dispatch!(self, kind => kind.run(ctx).await)
    }

    fn post_gate_id(&self, ledger: &[Block]) -> Option<i64> {
        dispatch!(self, kind => kind.post_gate_id(ledger))
    }

    async fn run_post_gate(&self, ctx: &AgencyCtx) -> Result<(), StoreError> {
        dispatch!(self, kind => kind.run_post_gate(ctx).await)
    }
}

impl Projection for BlockKind {
    fn group_role(&self) -> Option<crate::chat::Role> {
        dispatch!(self, kind => kind.group_role())
    }

    fn llm_parts(&self) -> Option<Vec<crate::llm::types::ContentPart>> {
        dispatch!(self, kind => kind.llm_parts())
    }

    fn llm_text(&self) -> Option<String> {
        dispatch!(self, kind => kind.llm_text())
    }

    fn forces_parts(&self) -> bool {
        dispatch!(self, kind => kind.forces_parts())
    }
}

fn string_field(block: &Block, key: &str) -> String {
    block
        .fields
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn i64_field(block: &Block, key: &str) -> i64 {
    block.fields.get(key).and_then(Value::as_i64).unwrap_or_default()
}

#[cfg(test)]
mod ratchet_tests;
#[cfg(test)]
mod tests;
