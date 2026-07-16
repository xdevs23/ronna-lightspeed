use crate::chat::{Block, BusEvent};
use crate::store::StoreError;

use super::{Agency, AgencyCtx, Awaiting, Projection};

/// The metadata ledger's ask for a derived title (docs/block-agency.md §2.2,
/// §8). The SYSTEM owes the derivation: `run()` emits the fulfillment wakeup
/// and stays not-done until a response follows it in the metadata ledger —
/// parking the metadata cursor here, with the per-tick re-emit as the retry
/// loop (§6). The block only asks; the fulfillment subsystem owns the
/// provider.
#[derive(Debug, Clone)]
pub struct MetadataTitleRequest {
    pub id: i64,
}

impl MetadataTitleRequest {
    pub(super) fn parse(block: &Block) -> Self {
        Self { id: block.id }
    }

    /// Does a response follow this request in the metadata ledger? The one
    /// settling predicate — the cursor's doneness and the fulfillment
    /// subsystem's delivery idempotency both answer through it.
    pub fn settled_in(&self, ledger: &[Block]) -> bool {
        ledger
            .iter()
            .skip_while(|b| b.id != self.id)
            .skip(1)
            .any(|b| b.block_type == "title_response")
    }
}

impl Agency for MetadataTitleRequest {
    fn awaiting(&self) -> Option<Awaiting> {
        Some(Awaiting::System)
    }

    async fn run(&self, ctx: &AgencyCtx) -> Result<bool, StoreError> {
        let ledger = ctx.store.list_metadata_blocks(ctx.conversation_id).await?;
        if self.settled_in(&ledger) {
            return Ok(true);
        }
        ctx.bus.send(BusEvent::MetadataRequestReady {
            conversation_id: ctx.conversation_id,
            request_id: self.id,
        });
        Ok(false)
    }
}

/// Lives in the metadata ledger, which never enters the neutral pass —
/// invisible by inertness, nothing special-cased.
impl Projection for MetadataTitleRequest {}
