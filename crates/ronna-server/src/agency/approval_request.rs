use crate::chat::Block;

use super::{Agency, ApprovalDecision, Awaiting, BlockKind, Projection};

/// The system's ask for a human's clearance on a tool call. Awaits an
/// out-of-band UI action (`Awaiting::OutOfBand` — parks like User, chat box
/// disabled), does no work of its own, and routes the redispatch walk to
/// the covered call only while an approved decision covers this request
/// AND the call still owes its body.
///
/// Stored with role User for a mechanical reason: `find_group_bounds`
/// walks the RAW role, so role User is what keeps approval blocks inside
/// the surrounding user-turn's fork/edit group boundary.
#[derive(Debug, Clone)]
pub struct ApprovalRequest {
    pub id: i64,
    pub for_block_id: i64,
}

impl ApprovalRequest {
    pub(super) fn parse(block: &Block) -> Self {
        Self {
            id: block.id,
            for_block_id: super::i64_field(block, "for_block_id"),
        }
    }

    /// The request covering `call_block_id`, if one has landed — the reverse
    /// lookup, symmetric with [`decision_in`](Self::decision_in). Id-keyed on
    /// the covered call and read off the LOCAL ledger only, so the runner's
    /// approval read and the routing predicates can never drift.
    pub fn covering(ledger: &[Block], call_block_id: i64) -> Option<ApprovalRequest> {
        ledger.iter().find_map(|b| match BlockKind::from_block(b) {
            BlockKind::ApprovalRequest(request) if request.for_block_id == call_block_id => {
                Some(request)
            }
            _ => None,
        })
    }

    /// The human's decision on THIS request, if one has landed. Id-keyed on
    /// the request — the decision-lookup counterpart to
    /// [`ToolCall::resolved_in`](super::ToolCall::resolved_in): THE
    /// decision-reading discipline, shared by this request's own routing and
    /// the runner's approval read so the two can never drift. Reads only the
    /// ledger it is handed — conversation-local, so a junction-shared request
    /// is decided per conversation, never globally.
    pub fn decision_in(&self, ledger: &[Block]) -> Option<ApprovalDecision> {
        ledger.iter().find_map(|b| match BlockKind::from_block(b) {
            BlockKind::ApprovalDecision(decision) if decision.for_block_id == self.id => {
                Some(decision)
            }
            _ => None,
        })
    }
}

impl Agency for ApprovalRequest {
    fn awaiting(&self) -> Option<Awaiting> {
        Some(Awaiting::OutOfBand)
    }

    fn post_gate_id(&self, ledger: &[Block]) -> Option<i64> {
        if !self.decision_in(ledger).is_some_and(|decision| decision.approved) {
            return None;
        }
        // Id-keyed and position-aware (§7 step 3): the route stays open only
        // while the covered call itself is unresolved — an unrelated result
        // landing later can never close it, and the call's own result closes
        // it for good (that IS the walk's idempotency).
        let call_block = ledger.iter().find(|b| b.id == self.for_block_id)?;
        match BlockKind::from_block(call_block) {
            BlockKind::ToolCall(call) if !call.resolved_in(ledger) => Some(self.for_block_id),
            _ => None,
        }
    }
}

/// System-only: the model must never learn permission was asked — no
/// content, no message boundary. Every hook stays at the invisible default
/// (pinned by the gating tests' model-view assertions).
impl Projection for ApprovalRequest {}
