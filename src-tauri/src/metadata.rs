//! Metadata subsystem — derived conversation properties on the SAME agency
//! lattice as conversation blocks (docs/block-agency.md §8: one machinery,
//! two ledgers).
//!
//! Spawned alongside the conversation actor, managed by its lifecycle.
//! Three components run per conversation:
//!
//! - **Policy watcher**: watches conversation blocks, expresses intent by
//!   appending request rows to the metadata ledger. Pure intent — never
//!   talks to a provider.
//! - **Metadata scheduler**: the generic ratchet instantiated over the
//!   metadata ledger ([`MetadataLedger`]), behind the conversation's latch.
//!   A request row parks the metadata cursor and re-emits its fulfillment
//!   wakeup per tick — the ratchet IS the retry loop (§6).
//! - **Fulfillment actor**: wakeup-driven consumer of
//!   `MetadataRequestReady`. Re-reads the metadata ledger at delivery
//!   (ledger-keyed idempotency), honors the latch (drop, not defer),
//!   lazy-binds a provider, streams, and writes the response row — whose
//!   insertion settles the parked request on the next tick.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use tauri::Manager;

use crate::agency::ratchet::{self, LedgerSource};
use crate::agency::{AgencyCtx, BlockKind, Projection};
use crate::chat::{self, Block, BusEvent, Role};
use crate::llm::{ProviderRegistry, ProviderRequest, ProviderResponse, ProviderTx};
use crate::reactive;
use crate::reactivity::ReadSignal;
use crate::store::{Store, StoreError};
use crate::turns::EventBus;

/// Maximum conversation blocks before we skip title derivation.
const TITLE_DERIVE_MAX_BLOCKS: usize = 8;

/// Fulfillment backoff: base delay after the first consecutive failure,
/// doubling per failure up to the cap.
const FULFILLMENT_BACKOFF_BASE: Duration = Duration::from_secs(1);
const FULFILLMENT_BACKOFF_CAP: Duration = Duration::from_secs(60);

/// Delivery throttle for failing fulfillment. §6 already gives us the retry
/// loop — the parked request re-emits its wakeup every tick — so a
/// deterministic provider failure (a delisted model, a dead endpoint)
/// otherwise re-streams on EVERY tick: the live 69-attempts-at-150ms storm.
/// This throttle spaces the REAL attempts; a wakeup arriving inside the
/// backoff window is dropped exactly like a latched one, and the parked
/// request re-emits later anyway. In-memory state is correct here: it is
/// throttling, not truth.
pub(crate) struct FulfillmentThrottle {
    state: std::sync::Mutex<ThrottleState>,
}

#[derive(Default)]
struct ThrottleState {
    consecutive_failures: u32,
    not_before: Option<Instant>,
}

impl FulfillmentThrottle {
    pub(crate) fn new() -> Self {
        Self { state: std::sync::Mutex::new(ThrottleState::default()) }
    }

    /// The delay applied after the Nth consecutive failure (1-based):
    /// base · 2^(N-1), capped.
    fn delay_after(failures: u32) -> Duration {
        FULFILLMENT_BACKOFF_BASE
            .saturating_mul(1u32 << (failures.saturating_sub(1)).min(6))
            .min(FULFILLMENT_BACKOFF_CAP)
    }

    /// Record one failed attempt; returns (consecutive failures, applied delay).
    pub(crate) fn record_failure(&self) -> (u32, Duration) {
        let mut state = self.state.lock().unwrap();
        state.consecutive_failures += 1;
        let delay = Self::delay_after(state.consecutive_failures);
        state.not_before = Some(Instant::now() + delay);
        (state.consecutive_failures, delay)
    }

    /// A fulfilled request clears the streak and the window.
    pub(crate) fn record_success(&self) {
        *self.state.lock().unwrap() = ThrottleState::default();
    }

    /// Consulted at DELIVERY: true while inside the backoff window.
    pub(crate) fn suppressed(&self) -> bool {
        self.state
            .lock()
            .unwrap()
            .not_before
            .is_some_and(|not_before| Instant::now() < not_before)
    }

    /// The attempt number the next dispatch represents (1 = first try).
    pub(crate) fn next_attempt(&self) -> u32 {
        self.state.lock().unwrap().consecutive_failures + 1
    }
}

/// Spawn the per-conversation metadata subsystem. Returns join handles so
/// the conversation actor can abort them on shutdown.
pub fn spawn(
    conv_id: i64,
    app: tauri::AppHandle,
    latched: ReadSignal<bool>,
) -> Vec<tokio::task::JoinHandle<()>> {
    vec![
        tokio::spawn(run_policy_watcher(conv_id, app.clone())),
        tokio::spawn(run_metadata_scheduler(conv_id, app.clone(), latched.clone())),
        tokio::spawn(run_fulfillment_actor(conv_id, app, latched)),
    ]
}

// ─── Policy watcher ─────────────────────────────────────────────────────────

/// Watches conversation blocks, cross-references the metadata table, and
/// expresses intent by inserting request rows. Never talks to a provider.
///
/// Deliberately NOT latch-gated — the §5/§6.1 insert-vs-act line: appending
/// an intent row is RECORDING data, exactly like the live-tail path records
/// a streamed call block while latched; it executes nothing, emits nothing,
/// and binds no provider. Acting on the row (the ratchet drive, the
/// fulfillment stream) is orchestration and rests behind the latch, so a
/// boot-latched conversation may accrue the request but derivation cannot
/// fire in a boot burst — it heals on the next unlatch via the cursor.
async fn run_policy_watcher(conv_id: i64, app: tauri::AppHandle) {
    let store = app.state::<Store>();
    let db_changes = store.changes.watcher();

    reactive! {
        db_changes.react();
        policy_tick(&store, conv_id).await;
    }
}

/// One policy pass: insert a `title_request` iff the conversation is small
/// enough, the assistant has spoken, and no request/response exists yet —
/// the once-only guard is the ledger itself.
pub(crate) async fn policy_tick(store: &Store, conv_id: i64) {
    let block_count = store.block_count(conv_id).await.unwrap_or(0);

    if block_count > 0
        && block_count <= TITLE_DERIVE_MAX_BLOCKS
        && !store.has_metadata(conv_id, "title_request").await.unwrap_or(true)
        && !store.has_metadata(conv_id, "title_response").await.unwrap_or(true)
        && store.has_assistant_blocks(conv_id).await.unwrap_or(false)
    {
        let source_block_id = store
            .list_blocks(conv_id)
            .await
            .ok()
            .and_then(|b| b.first().map(|block| block.id));

        match store
            .insert_metadata(conv_id, "title_request", source_block_id, None)
            .await
        {
            Ok(_) => tracing::info!(conversation_id = conv_id, "title_request inserted"),
            Err(e) => tracing::error!(conversation_id = conv_id, error = %e, "title_request insert failed"),
        }
    }
}

// ─── The metadata ratchet ───────────────────────────────────────────────────

/// The metadata ledger: insertion-ordered metadata rows surfaced as generic
/// blocks, cursor on `conversations.last_processed_metadata_id`. Handed to
/// the SAME `drive_ledger` the conversation scheduler uses — the ratchet
/// never knows which ledger it drives (§8).
pub(crate) struct MetadataLedger;

impl LedgerSource for MetadataLedger {
    async fn list(&self, ctx: &AgencyCtx) -> Result<Vec<Block>, StoreError> {
        ctx.store.list_metadata_blocks(ctx.conversation_id).await
    }

    async fn cursor(&self, ctx: &AgencyCtx) -> Result<i64, StoreError> {
        ctx.store.metadata_cursor(ctx.conversation_id).await
    }

    async fn persist_cursor(&self, ctx: &AgencyCtx, confirmed_id: i64) -> Result<(), StoreError> {
        ctx.store.update_metadata_cursor(ctx.conversation_id, confirmed_id).await
    }
}

/// One metadata scheduler tick: rest while latched (§5 — a latched
/// conversation drives NEITHER ledger), otherwise drive the metadata cursor.
/// The metadata frontier never owes a model turn (its kinds await System or
/// nothing), so unlike the conversation tick there is no gate signal to wire.
pub(crate) async fn metadata_tick(ctx: &AgencyCtx, latched: bool) -> Option<ratchet::Outcome> {
    if latched {
        return None;
    }
    match ratchet::drive_ledger(ctx, &MetadataLedger).await {
        Ok(outcome) => {
            tracing::debug!(conversation_id = ctx.conversation_id, ?outcome, "metadata tick");
            Some(outcome)
        }
        Err(e) => {
            tracing::error!(conversation_id = ctx.conversation_id, error = %e, "metadata scheduler: drive failed");
            None
        }
    }
}

/// Metadata scheduler — the SINGLE driver of the metadata cursor for its
/// conversation, behind the SAME latch signal as the conversation scheduler.
async fn run_metadata_scheduler(
    conv_id: i64,
    app: tauri::AppHandle,
    read_latched: ReadSignal<bool>,
) {
    let store = app.state::<Store>();
    let bus = app.state::<Arc<EventBus>>();
    let ctx = AgencyCtx {
        conversation_id: conv_id,
        store: store.inner().clone(),
        bus: bus.inner().clone(),
    };
    let db_changes = store.changes.watcher();

    reactive! {
        let latched = read_latched.get();
        db_changes.react();

        metadata_tick(&ctx, latched).await;
    }
}

// ─── Fulfillment actor ──────────────────────────────────────────────────────

/// Wakeup-driven fulfillment: subscribes to `MetadataRequestReady` on the
/// bus. Truth is the metadata ledger, the wakeup a prompt to re-derive (§6).
async fn run_fulfillment_actor(
    conv_id: i64,
    app: tauri::AppHandle,
    latched: ReadSignal<bool>,
) {
    fulfillment_loop(conv_id, app, latched, None, Arc::new(FulfillmentThrottle::new())).await
}

/// The delivery loop, runtime-generic so tests can drive it over the mock
/// runtime with a stub provider channel pre-cached in `provider_tx` (the
/// lazy bind then never touches the registry) and an externally observable
/// throttle.
pub(crate) async fn fulfillment_loop<R: tauri::Runtime>(
    conv_id: i64,
    app: tauri::AppHandle<R>,
    latched: ReadSignal<bool>,
    mut provider_tx: Option<ProviderTx>,
    throttle: Arc<FulfillmentThrottle>,
) {
    let store = app.state::<Store>().inner().clone();
    let bus = app.state::<Arc<EventBus>>().inner().clone();
    let mut rx = bus.subscribe_internal();
    // Same-process concurrency guard — wakeups re-arrive while a stream is
    // in flight; the ingestion reader clears it when the stream settles.
    // The ledger check below is the correctness guard.
    let streaming = Arc::new(AtomicBool::new(false));

    loop {
        match rx.recv().await {
            Ok(BusEvent::MetadataRequestReady { conversation_id, request_id })
                if conversation_id == conv_id =>
            {
                // §5 at delivery: a wakeup delivered while latched is
                // DROPPED, not deferred — the parked request re-emits on the
                // next unlatched tick; the ratchet is the retry loop.
                if latched.get() {
                    continue;
                }
                // Backoff, same drop-not-defer shape: inside the window the
                // wakeup dies here and the parked request re-emits later.
                if throttle.suppressed() {
                    tracing::debug!(
                        conversation_id = conv_id,
                        request_id,
                        "fulfillment backoff — suppressed retry, wakeup dropped"
                    );
                    continue;
                }
                if streaming.load(Ordering::Relaxed) {
                    continue;
                }

                // Ledger-keyed idempotency at delivery: re-read and act iff
                // the durable state still calls for it — a duplicate or
                // stale wakeup is a no-op.
                let ledger = match store.list_metadata_blocks(conv_id).await {
                    Ok(ledger) => ledger,
                    Err(e) => {
                        tracing::warn!(conversation_id = conv_id, error = %e, "fulfillment: metadata read failed");
                        continue;
                    }
                };
                let request = ledger
                    .iter()
                    .find(|b| b.id == request_id)
                    .map(BlockKind::from_block);
                let Some(BlockKind::MetadataTitleRequest(request)) = request else {
                    continue;
                };
                if request.settled_in(&ledger) {
                    continue;
                }

                let Some(tx) =
                    ensure_provider(conv_id, &app, &mut provider_tx, &streaming, &throttle).await
                else {
                    // A binding failure (deleted/misconfigured provider config)
                    // is as deterministic as a delisted model — without a
                    // recorded failure it would re-stream on EVERY tick, the
                    // same unbounded storm the stream-failure arm already
                    // throttles. Open the window here too.
                    let (failures, delay) = throttle.record_failure();
                    tracing::warn!(
                        conversation_id = conv_id,
                        request_id,
                        consecutive_failures = failures,
                        backoff_ms = delay.as_millis() as u64,
                        "fulfillment could not bind a provider — backing off"
                    );
                    continue;
                };
                let attempt = throttle.next_attempt();
                if attempt > 1 {
                    tracing::info!(conversation_id = conv_id, request_id, attempt, "fulfillment retry");
                }
                if request_title_stream(&store, conv_id, &tx).await {
                    streaming.store(true, Ordering::Relaxed);
                }
            }
            Ok(_) => {}
            Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                tracing::warn!(conversation_id = conv_id, skipped = n, "fulfillment actor lagged — wakeups dropped");
            }
            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
        }
    }
}

/// The title derivation reads prose only: user/assistant blocks that
/// contribute text on the projection axis (their own `llm_text` answer) —
/// no tool calls, no tool results, no reasoning, no system rows. Tool
/// history is token noise here, and tool-shaped messages without declared
/// tools risk provider rejections.
fn title_source_blocks(blocks: Vec<Block>) -> Vec<Block> {
    blocks
        .into_iter()
        .filter(|block| {
            let kind = BlockKind::from_block(block);
            matches!(kind.group_role(), Some(Role::User | Role::Assistant))
                && kind.llm_text().is_some_and(|text| !text.is_empty())
        })
        .collect()
}

/// Build the derivation request off the conversation's prose and send it.
/// Returns whether a stream request went out.
async fn request_title_stream(store: &Store, conv_id: i64, tx: &ProviderTx) -> bool {
    let blocks = match store.list_blocks(conv_id).await {
        Ok(b) => title_source_blocks(b),
        Err(_) => return false,
    };
    if blocks.is_empty() {
        return false;
    }

    // Append a title instruction to the conversation's prose
    let mut title_blocks = blocks;
    title_blocks.push(chat::Block {
        id: 0,
        role: Some(chat::Role::User),
        block_type: "text".into(),
        created_at: String::new(),
        fields: {
            let mut m = serde_json::Map::new();
            m.insert(
                "content".into(),
                serde_json::Value::String(
                    "Generate a concise title (3-7 words) for this conversation. \
                     Return ONLY the title text, no quotes, no explanation."
                        .into(),
                ),
            );
            m
        },
    });

    tx.send(ProviderRequest::Stream {
        blocks: title_blocks,
        model: crate::llm::ModelSelector::Lightweight,
        tools: vec![],
        // Title derivation uses the lightweight model with no reasoning.
        reasoning: None,
    })
    .is_ok()
}

/// Ingestion reader for the fulfillment actor. Collects text deltas, writes
/// `title_response` metadata, and emits `TitleUpdated` on the bus.
pub(crate) async fn run_fulfillment_ingestion<R: tauri::Runtime>(
    conv_id: i64,
    app: tauri::AppHandle<R>,
    mut provider_rx: crate::llm::ProviderRx,
    streaming: Arc<AtomicBool>,
    throttle: Arc<FulfillmentThrottle>,
) {
    let store = app.state::<Store>();
    let bus = app.state::<Arc<EventBus>>();

    let mut title = String::new();

    while let Some(response) = provider_rx.recv().await {
        match response {
            ProviderResponse::Event(crate::llm::types::StreamEvent::TextDelta { text }) => {
                title.push_str(&text);
            }
            ProviderResponse::Done => {
                let trimmed = title.trim().trim_matches('"').trim();

                if !trimmed.is_empty() {
                    let source_block_id = store
                        .list_blocks(conv_id)
                        .await
                        .ok()
                        .and_then(|b| b.first().map(|block| block.id));

                    let _ = store
                        .insert_metadata(conv_id, "title_response", source_block_id, Some(trimmed))
                        .await;

                    bus.send(BusEvent::TitleUpdated {
                        conversation_id: conv_id,
                        title: trimmed.to_owned(),
                    });

                    tracing::info!(conversation_id = conv_id, title = trimmed, "title derived");
                    throttle.record_success();
                } else {
                    // A stream that produced no title is a failed attempt —
                    // an empty deterministic response would otherwise retry
                    // unthrottled every tick.
                    let (failures, delay) = throttle.record_failure();
                    tracing::warn!(
                        conversation_id = conv_id,
                        consecutive_failures = failures,
                        backoff_ms = delay.as_millis() as u64,
                        "title derivation produced no text — backing off"
                    );
                }

                title.clear();
                streaming.store(false, Ordering::Relaxed);
            }
            ProviderResponse::Error(e) => {
                // The streaming flag clears and the still-parked request
                // re-emits on the next tick — the ratchet retries (§6),
                // spaced by the throttle at delivery.
                let (failures, delay) = throttle.record_failure();
                tracing::warn!(
                    conversation_id = conv_id,
                    error = %e,
                    consecutive_failures = failures,
                    backoff_ms = delay.as_millis() as u64,
                    "title derivation error — backing off"
                );
                title.clear();
                streaming.store(false, Ordering::Relaxed);
            }
            _ => {}
        }
    }
}

// ─── Provider binding ───────────────────────────────────────────────────────

async fn ensure_provider<R: tauri::Runtime>(
    conv_id: i64,
    app: &tauri::AppHandle<R>,
    cached_tx: &mut Option<ProviderTx>,
    streaming: &Arc<AtomicBool>,
    throttle: &Arc<FulfillmentThrottle>,
) -> Option<ProviderTx> {
    if let Some(tx) = cached_tx.as_ref() {
        if !tx.is_closed() {
            return Some(tx.clone());
        }
    }
    *cached_tx = None;

    let store = app.state::<Store>();
    let deferred = app.state::<crate::deferred::Deferred<ProviderRegistry>>();
    let registry = deferred.get().await;

    let conv = store.find_conversation(conv_id).await.ok()??;
    let instance = store
        .find_provider_instance(conv.model.provider_id.clone())
        .await
        .ok()??;
    let module = registry.get(&instance.provider_type)?;
    let config = module
        .get_config(conv.model.provider_id.clone())
        .await
        .ok()??;

    let (tx, rx) = module.bind(conv_id, conv.model.provider_id.clone(), config);

    tokio::spawn(run_fulfillment_ingestion(
        conv_id,
        app.clone(),
        rx,
        Arc::clone(streaming),
        Arc::clone(throttle),
    ));

    *cached_tx = Some(tx.clone());
    tracing::info!(conversation_id = conv_id, "metadata provider bound");
    Some(tx)
}

#[cfg(test)]
mod agency_tests;
