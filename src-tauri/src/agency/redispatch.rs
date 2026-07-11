//! The redispatch walk — the deferred-work side of the ratchet family
//! (docs/block-agency.md §7 step 3). Each unlatched tick it anchors on the
//! LATEST block: if that block routes (`post_gate_id` != None), the walk
//! follows the chain to its terminus and unwinds calling `run_post_gate` on
//! each block, terminus first. It runs ungated by the model-turn axis —
//! deferred work resumes even when no turn is owed — and never names a
//! block type: routing AND idempotency live entirely in the kinds'
//! `post_gate_id` returning None once nothing is owed, so re-driving every
//! tick is safe. The scheduler is the single driver per conversation (no
//! concurrent walks) — the same discipline as `ratchet::drive`.

use crate::store::StoreError;

use super::{Agency, AgencyCtx, BlockKind};

pub async fn walk(ctx: &AgencyCtx) -> Result<(), StoreError> {
    let ledger = ctx.store.list_blocks(ctx.conversation_id).await?;
    let Some(anchor) = ledger.last() else {
        return Ok(());
    };

    let mut chain = vec![BlockKind::from_block(anchor)];
    let mut visited = vec![anchor.id];
    loop {
        let head = chain.last().expect("the chain starts non-empty and only grows");
        let Some(next_id) = head.post_gate_id(&ledger) else {
            break;
        };
        // A routing cycle is malformed recorded data — stop, don't spin.
        if visited.contains(&next_id) {
            tracing::warn!(
                conversation_id = ctx.conversation_id,
                block_id = next_id,
                "redispatch: routing cycle — walk stopped"
            );
            break;
        }
        let Some(next) = ledger.iter().find(|b| b.id == next_id) else {
            break;
        };
        visited.push(next_id);
        chain.push(BlockKind::from_block(next));
    }

    if chain.len() == 1 {
        return Ok(());
    }
    for kind in chain.iter().rev() {
        kind.run_post_gate(ctx).await?;
    }
    Ok(())
}
