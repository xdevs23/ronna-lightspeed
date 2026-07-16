use serde_json::Value;

use crate::chat::{ApprovalChoice, Block};

use super::{Agency, Awaiting, BlockKind, Projection};

/// The human's verdict on an approval request. Approved → routes the walk
/// to its request (which routes on to the call) while the underlying call
/// still owes its body; denied → routes nowhere, ever — the submit path
/// resolved the call with its tool error in the same step.
#[derive(Debug, Clone)]
pub struct ApprovalDecision {
    pub id: i64,
    pub for_block_id: i64,
    pub approved: bool,
}

impl ApprovalDecision {
    pub(super) fn parse(block: &Block) -> Self {
        Self {
            id: block.id,
            for_block_id: super::i64_field(block, "for_block_id"),
            approved: block.fields.get("decision").and_then(Value::as_str)
                == Some(ApprovalChoice::Approved.as_str()),
        }
    }
}

impl Agency for ApprovalDecision {
    fn awaiting(&self) -> Option<Awaiting> {
        Some(Awaiting::OutOfBand)
    }

    fn post_gate_id(&self, ledger: &[Block]) -> Option<i64> {
        if !self.approved {
            return None;
        }
        let request_block = ledger.iter().find(|b| b.id == self.for_block_id)?;
        let BlockKind::ApprovalRequest(request) = BlockKind::from_block(request_block) else {
            return None;
        };
        // Same id-keyed, position-aware discipline as the request's own
        // routing: once the underlying call's result exists, nothing is owed.
        let call_block = ledger.iter().find(|b| b.id == request.for_block_id)?;
        match BlockKind::from_block(call_block) {
            BlockKind::ToolCall(call) if !call.resolved_in(ledger) => Some(self.for_block_id),
            _ => None,
        }
    }
}

/// System-only: the model must never learn permission was decided — no
/// content, no message boundary. Every hook stays at the invisible default
/// (pinned by the gating tests' model-view assertions).
impl Projection for ApprovalDecision {}

/// The tool error a denial records on the originating call — built so the
/// model learns WHO denied and why: `system_reason` means the system
/// auto-rejected, `user_reason` means the human typed it.
pub fn denial_error_text(system_reason: Option<&str>, user_reason: Option<&str>) -> String {
    match (system_reason, user_reason) {
        (Some(system), Some(user)) => format!(
            "The system denied this action automatically: {system} The user added: {user}"
        ),
        (Some(system), None) => format!("The system denied this action automatically: {system}"),
        (None, Some(user)) => format!("The user denied this action. Reason: {user}"),
        (None, None) => "The user denied this action.".to_string(),
    }
}
