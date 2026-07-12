//! The ratchet — the ONE place a processed cursor moves
//! (docs/block-agency.md §3–§4). It drives every block's Agency hooks
//! blindly, forward from the persisted cursor, and reports whether the
//! frontier owes a model turn. It never names a block type and never
//! branches on a domain concept; per-kind behavior lives on the kinds.
//! One machinery, two ledgers (§8): the drive runs over whatever
//! [`LedgerSource`] the caller instantiates it with and never knows which.

use crate::chat::Block;
use crate::store::StoreError;

use super::{Agency, AgencyCtx, Awaiting, BlockKind};

/// The drive's one seam onto persistence: list the ledger, read its cursor,
/// persist its cursor. Each instantiation hands in its own triple — the
/// ratchet stays ledger-blind (§8: one machinery, two ledgers). Closed set,
/// in-crate consumers only, so native `async fn` with static dispatch.
#[allow(async_fn_in_trait)]
pub trait LedgerSource {
    async fn list(&self, ctx: &AgencyCtx) -> Result<Vec<Block>, StoreError>;
    async fn cursor(&self, ctx: &AgencyCtx) -> Result<i64, StoreError>;
    async fn persist_cursor(&self, ctx: &AgencyCtx, confirmed_id: i64) -> Result<(), StoreError>;
}

/// The conversation ledger: junction-ordered blocks, cursor on
/// `conversations.last_processed_block_id` (§3.1).
pub struct ConversationLedger;

impl LedgerSource for ConversationLedger {
    async fn list(&self, ctx: &AgencyCtx) -> Result<Vec<Block>, StoreError> {
        ctx.store.list_blocks(ctx.conversation_id).await
    }

    async fn cursor(&self, ctx: &AgencyCtx) -> Result<i64, StoreError> {
        ctx.store.cursor(ctx.conversation_id).await
    }

    async fn persist_cursor(&self, ctx: &AgencyCtx, confirmed_id: i64) -> Result<(), StoreError> {
        ctx.store.update_cursor(ctx.conversation_id, confirmed_id).await
    }
}

/// The result of one drive over a conversation's ledger.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Outcome {
    /// The persisted cursor after the drive — the last CONFIRMED block id,
    /// 0 when nothing is confirmed yet.
    pub cursor: i64,
    /// The frontier gate (§4): the cursor reached the LAST block and that
    /// block awaits the model. Never a backward scan.
    pub owes_turn: bool,
    /// The drive stopped before confirming the tail — a block reported
    /// not-done (or its run() failed); a fresh tick re-drives it.
    pub parked: bool,
    /// The tail block's own ask, straight off `awaiting()` — published on
    /// `ConversationState` so the frontend can tell an out-of-band ask
    /// (chat box disabled) from a human chat reply. Orthogonal to
    /// `owes_turn`, which additionally requires the drained cursor.
    pub awaiting: Option<Awaiting>,
}

/// The conversation instantiation of [`drive_ledger`] — the turn
/// scheduler's drive.
pub async fn drive(ctx: &AgencyCtx) -> Result<Outcome, StoreError> {
    drive_ledger(ctx, &ConversationLedger).await
}

/// Drive a ledger forward, inclusively, from its persisted cursor.
///
/// Each block's `run()` does its own work and reports doneness; on done the
/// cursor advances to that block id and persists, on not-done the drive
/// parks there (§3). `run()`'s own effects commit before the cursor persist,
/// so a crash between the two leaves the cursor BEHIND a persisted block and
/// the inclusive re-drive re-runs an idempotent, now-done block (§3.1). The
/// cursor only ever takes ids of blocks iterated from the ledger.
pub async fn drive_ledger(
    ctx: &AgencyCtx,
    source: &impl LedgerSource,
) -> Result<Outcome, StoreError> {
    let ledger = source.list(ctx).await?;
    let mut cursor = source.cursor(ctx).await?;

    // Anchor the persisted cursor to a POSITION in the ledger order; an
    // unknown anchor (0, or a block since removed) re-derives from the
    // start — the inclusive re-drive is always safe.
    let start = ledger.iter().position(|b| b.id == cursor).unwrap_or(0);

    let mut parked = false;
    for block in &ledger[start..] {
        match BlockKind::from_block(block).run(ctx).await {
            Ok(true) => {
                if cursor != block.id {
                    source.persist_cursor(ctx, block.id).await?;
                    cursor = block.id;
                }
            }
            Ok(false) => {
                parked = true;
                break;
            }
            Err(e) => {
                // Never advance past a failed block — a fresh tick re-drives.
                tracing::error!(
                    conversation_id = ctx.conversation_id,
                    block_id = block.id,
                    error = %e,
                    "ratchet: run() failed — parked for re-drive"
                );
                parked = true;
                break;
            }
        }
    }

    let awaiting = ledger
        .last()
        .and_then(|tail| BlockKind::from_block(tail).awaiting());
    let owes_turn = !parked && awaiting == Some(Awaiting::Model);

    Ok(Outcome { cursor, owes_turn, parked, awaiting })
}

/// The frontier oracle (§12): drive a bare in-memory ledger through the
/// ratchet and observe the Outcome — keeps unit tests off the full reactive
/// stack. Every drive asserts the cursor invariant from group E: the
/// persisted cursor only ever takes block ids present in the ledger.
#[cfg(test)]
pub(crate) mod oracle {
    use std::sync::Arc;

    use tokio::sync::broadcast::error::TryRecvError;

    use crate::chat::{BusEvent, Role};
    use crate::store::Store;
    use crate::turns::EventBus;

    use super::super::AgencyCtx;
    use super::Outcome;

    pub(crate) struct Oracle {
        pub ctx: AgencyCtx,
        pub rx: tokio::sync::broadcast::Receiver<BusEvent>,
    }

    impl Oracle {
        pub async fn new() -> Self {
            let store = Store::in_memory().unwrap();
            let conversation_id = store
                .create_conversation("p1".into(), "model".into(), "model".into(), "".into())
                .await
                .unwrap();
            let bus = Arc::new(EventBus::new());
            let rx = bus.subscribe_internal();
            Self { ctx: AgencyCtx { conversation_id, store, bus }, rx }
        }

        /// A second oracle over the same store and bus, scoped to another
        /// conversation (fork tests). Subscribes fresh, so it only observes
        /// emissions from this point on.
        pub fn scoped_to(&self, conversation_id: i64) -> Self {
            Self {
                ctx: AgencyCtx {
                    conversation_id,
                    store: self.ctx.store.clone(),
                    bus: Arc::clone(&self.ctx.bus),
                },
                rx: self.ctx.bus.subscribe_internal(),
            }
        }

        pub async fn drive(&self) -> Outcome {
            let outcome = super::drive(&self.ctx).await.unwrap();
            let persisted = self.ctx.store.cursor(self.ctx.conversation_id).await.unwrap();
            assert_eq!(outcome.cursor, persisted, "outcome mirrors the persisted cursor");
            if persisted != 0 {
                let ledger = self.ctx.store.list_blocks(self.ctx.conversation_id).await.unwrap();
                assert!(
                    ledger.iter().any(|b| b.id == persisted),
                    "the cursor only ever takes block ids present in the ledger"
                );
            }
            outcome
        }

        pub async fn cursor(&self) -> i64 {
            self.ctx.store.cursor(self.ctx.conversation_id).await.unwrap()
        }

        pub async fn ledger_ids(&self) -> Vec<i64> {
            self.ctx
                .store
                .list_blocks(self.ctx.conversation_id)
                .await
                .unwrap()
                .iter()
                .map(|b| b.id)
                .collect()
        }

        pub async fn user_text(&self, content: &str) -> i64 {
            self.ctx.store.insert_text_block(self.ctx.conversation_id, Role::User, content.into()).await.unwrap()
        }

        pub async fn assistant_text(&self, content: &str) -> i64 {
            self.ctx.store.insert_text_block(self.ctx.conversation_id, Role::Assistant, content.into()).await.unwrap()
        }

        pub async fn call(&self, tool_call_id: &str) -> i64 {
            self.ctx
                .store
                .insert_tool_call_block(
                    self.ctx.conversation_id,
                    Role::Assistant,
                    tool_call_id.into(),
                    "read_file".into(),
                    "{}".into(),
                    false,
                    None,
                )
                .await
                .unwrap()
        }

        pub async fn result(&self, tool_call_id: &str) -> i64 {
            self.ctx
                .store
                .insert_tool_result_block(self.ctx.conversation_id, tool_call_id.into(), "ok".into())
                .await
                .unwrap()
        }

        pub async fn status(&self, status: &str) -> i64 {
            self.ctx.store.insert_status_block(self.ctx.conversation_id, status.into(), None).await.unwrap()
        }

        #[track_caller]
        pub fn expect_wakeup(&mut self, tool_call_id: &str) {
            match self.rx.try_recv().expect("expected a ToolCallReady wakeup") {
                BusEvent::ToolCallReady { conversation_id, tool_call_id: id } => {
                    assert_eq!(conversation_id, self.ctx.conversation_id);
                    assert_eq!(id, tool_call_id);
                }
                other => panic!("expected ToolCallReady, got {other:?}"),
            }
        }

        #[track_caller]
        pub fn expect_silence(&mut self) {
            assert!(
                matches!(self.rx.try_recv(), Err(TryRecvError::Empty)),
                "expected no bus emission"
            );
        }
    }
}
