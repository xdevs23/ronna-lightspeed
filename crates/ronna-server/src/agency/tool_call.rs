use serde_json::Value;

use crate::chat::{Block, BusEvent, Role};
use crate::llm::types::ContentPart;
use crate::store::StoreError;

use super::{Agency, AgencyCtx, Awaiting, Projection};

/// A model's request for tool work. A regular call owes the SYSTEM its
/// execution: `run()` emits the `ToolCallReady` wakeup and stays not-done
/// until a result or error with this `tool_call_id` follows in the ledger —
/// parking the cursor here IS the "don't stream while calls dangle" guard.
/// An interactive call owes the USER the reply; the system does nothing.
#[derive(Debug, Clone)]
pub struct ToolCall {
    pub id: i64,
    pub role: Option<Role>,
    pub tool_call_id: String,
    pub name: String,
    /// The raw input string as stored; parsed to JSON only at projection
    /// time so malformed input degrades instead of panicking.
    pub input: String,
    /// Stamped on the block at insert — a fact about the tool at execution
    /// time, surfaced by the block loader; absent (bare block) means false.
    pub interactive: bool,
}

impl ToolCall {
    pub(super) fn parse(block: &Block) -> Self {
        Self {
            id: block.id,
            role: block.role,
            tool_call_id: super::string_field(block, "tool_call_id"),
            name: super::string_field(block, "name"),
            input: super::string_field(block, "input"),
            interactive: block
                .fields
                .get("interactive")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        }
    }

    /// Does a result or error for this call follow it in the ledger?
    /// Keyed on the specific `tool_call_id`, never on kind alone — an
    /// unrelated result landing later must never settle this call. THE
    /// resolution discipline: the approval kinds' routing and the runner's
    /// ledger idempotency all answer through this one predicate.
    pub fn resolved_in(&self, ledger: &[Block]) -> bool {
        ledger
            .iter()
            .skip_while(|b| b.id != self.id)
            .skip(1)
            .any(|b| {
                matches!(b.block_type.as_str(), "tool_result" | "tool_error")
                    && b.fields.get("tool_call_id").and_then(Value::as_str)
                        == Some(self.tool_call_id.as_str())
            })
    }
}

impl Agency for ToolCall {
    fn awaiting(&self) -> Option<Awaiting> {
        Some(if self.interactive { Awaiting::User } else { Awaiting::System })
    }

    async fn run(&self, ctx: &AgencyCtx) -> Result<bool, StoreError> {
        if self.interactive {
            return Ok(true);
        }
        let ledger = ctx.store.list_blocks(ctx.conversation_id).await?;
        if self.resolved_in(&ledger) {
            return Ok(true);
        }
        ctx.bus.send(BusEvent::ToolCallReady {
            conversation_id: ctx.conversation_id,
            tool_call_id: self.tool_call_id.clone(),
        });
        Ok(false)
    }

    /// The deferred body IS the block's own `run()` — the ONE execution
    /// path (§7 step 2): the walk's unwind re-emits the same wakeup the
    /// cursor emits, and the runner chokepoint stays the only place a tool
    /// body executes.
    async fn run_post_gate(&self, ctx: &AgencyCtx) -> Result<(), StoreError> {
        self.run(ctx).await.map(|_| ())
    }
}

impl Projection for ToolCall {
    fn group_role(&self) -> Option<Role> {
        self.role
    }

    /// A native part only — the model's own request is never echoed back as
    /// text. Non-JSON input rides as a JSON string, verbatim: degrade, never
    /// panic.
    fn llm_parts(&self) -> Option<Vec<ContentPart>> {
        let input = serde_json::from_str(&self.input)
            .unwrap_or(Value::String(self.input.clone()));
        Some(vec![ContentPart::ToolUse {
            id: self.tool_call_id.clone(),
            name: self.name.clone(),
            input,
        }])
    }

    fn forces_parts(&self) -> bool {
        true
    }
}
