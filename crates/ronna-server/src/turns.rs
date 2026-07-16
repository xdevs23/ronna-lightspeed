use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use crate::agency::{ratchet, redispatch, Agency, AgencyCtx, BlockKind};
use crate::app_context::AppContext;
use crate::chat::{ApprovalChoice, BusEvent, InputBlock, Role};
use crate::llm::{ProviderRequest, ProviderTx};
use crate::llm::types::StopReason;
use crate::reactive;
use crate::reactivity::{create_signal, ReadSignal, WriteSignal};
use crate::store::{Store, StoreError};
use crate::tools::{self, ToolRegistry};

/// Bound on the push hub's replay ring. A subscriber attaching at a known seq
/// replays every buffered envelope after it (docs/client-server.md §4); older
/// envelopes have fallen out of the window, and a subscriber that far behind
/// takes a fresh snapshot (BLOCKS_QUERY) instead — the same snapshot-then-
/// subscribe model the ledger already guarantees for a process restart.
const PUSH_REPLAY_CAPACITY: usize = 1024;

/// One push, typed: the bus event plus its ordering metadata (`seq` assigned
/// under the hub lock, `ts` the wall clock at publish). Every subscriber
/// receives this and serializes it for its own transport — the desktop
/// shell's Tauri `Channel` folds `seq`/`ts` into the event JSON (the shape
/// that frontend has always received); the WebSocket layer wraps it in
/// `ronna_contracts::ServerMessage::Push`. The event itself IS the contracts
/// type (`chat::BusEvent` re-exports it), so there is nothing to convert.
#[derive(Clone)]
pub struct PushEnvelope {
    pub seq: u64,
    pub ts: u64,
    pub event: BusEvent,
}

/// A push subscriber. `deliver` returns `false` when the sink is closed, so the
/// hub prunes it on the next publish. The desktop shell wraps a
/// `tauri::ipc::Channel` in one of these; the WS layer (`server::ws`) wraps a
/// connection's outbound queue.
///
/// Contract: `deliver` runs under the hub's global lock (that is what buys
/// global ordering and gap-free attach, §4), so an implementation MUST NOT
/// block or await inside it — hand the envelope to a non-blocking queue and
/// return. It also SHOULD NOT panic; a panic is nonetheless isolated by the hub
/// ([`deliver_isolated`]) and treated as a closed sink (pruned), so one broken
/// sink can never poison the lock and take down every conversation's push bus.
pub trait PushSink: Send + Sync {
    fn deliver(&self, envelope: &PushEnvelope) -> bool;
}

/// Deliver to one sink, isolating a panic. A well-behaved sink returns `false`
/// when closed (and is pruned); a *misbehaving* sink that panics must not
/// poison the hub's `Mutex` — every other publish site would then panic on
/// `.lock().unwrap()` and the push bus would be dead for the rest of the
/// process. So a panic is caught here and treated as a closed sink. Delivery
/// still happens under the hub lock (global ordering + gap-free attach, §4);
/// the isolation only bounds the blast radius of a broken sink to that sink.
fn deliver_isolated(sink: &Arc<dyn PushSink>, envelope: &PushEnvelope) -> bool {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| sink.deliver(envelope)))
        .unwrap_or_else(|_| {
            tracing::error!(seq = envelope.seq, "push sink panicked; pruning it");
            false
        })
}

/// The single ordered fan-out primitive (docs/client-server.md §4). One lock
/// serializes sequence assignment, replay-buffer append, and delivery, which
/// buys two guarantees:
///
/// - **One global order.** `seq` is monotonic and equal to both buffer order
///   and delivery order — there is no per-client bespoke emission path.
/// - **Gap-free attach.** `attach` registers a sink and replays the buffered
///   tail under the same lock a publish takes, so a concurrent publish is
///   either already in the replay buffer (replayed) or lands strictly after the
///   attach completes (delivered live) — never lost, never duplicated.
struct PushHub {
    state: Mutex<HubState>,
}

struct HubState {
    next_seq: u64,
    sinks: Vec<Arc<dyn PushSink>>,
    replay: VecDeque<PushEnvelope>,
}

impl PushHub {
    fn new() -> Self {
        Self {
            state: Mutex::new(HubState {
                next_seq: 1,
                sinks: Vec::new(),
                replay: VecDeque::with_capacity(PUSH_REPLAY_CAPACITY),
            }),
        }
    }

    /// Assign the next seq, build the envelope, buffer it, and fan it out —
    /// all under the lock so ordering and gap-free attach hold. Returns the seq.
    fn publish(&self, event: &BusEvent) -> u64 {
        let mut state = self.state.lock().unwrap();
        let seq = state.next_seq;
        state.next_seq += 1;

        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos() as u64;

        let envelope = PushEnvelope { seq, ts, event: event.clone() };
        if state.replay.len() == PUSH_REPLAY_CAPACITY {
            state.replay.pop_front();
        }
        state.replay.push_back(envelope.clone());

        state.sinks.retain(|sink| deliver_isolated(sink, &envelope));
        seq
    }

    /// Register a sink. With `replay_after: Some(seq)`, first replays every
    /// buffered envelope after that seq (gap-free reconnect); with `None`, the
    /// sink only sees future pushes (today's single-subscriber behavior, where
    /// the client re-fetches state via `BlocksChanged`).
    fn attach(&self, sink: Arc<dyn PushSink>, replay_after: Option<u64>) {
        let mut state = self.state.lock().unwrap();
        if let Some(after) = replay_after {
            for envelope in state.replay.iter() {
                if envelope.seq > after {
                    let _ = deliver_isolated(&sink, envelope);
                }
            }
        }
        state.sinks.push(sink);
    }
}

/// Global event bus — the single ordered push hub for all clients plus an
/// in-process broadcast for backend reactors.
///
/// Clients (the desktop shell's Tauri `Channel`, WebSocket connections)
/// subscribe through [`EventBus::attach`]. The Lattice reactor and other backend loops
/// subscribe internally via [`EventBus::subscribe_internal`]. Any backend
/// component pushes typed events through [`EventBus::send`], which fans out to
/// the hub (ordered, replayable) and the backend broadcast. Events are
/// multiplexed by conversation ID at the consumer.
pub struct EventBus {
    hub: PushHub,
    broadcast: tokio::sync::broadcast::Sender<BusEvent>,
}

impl EventBus {
    pub fn new() -> Self {
        let (tx, _) = tokio::sync::broadcast::channel(256);
        Self {
            hub: PushHub::new(),
            broadcast: tx,
        }
    }

    /// Attach a push subscriber. See [`PushHub::attach`] for the replay
    /// semantics; the desktop shell passes `None` (live-only), a reconnecting
    /// WebSocket passes `Some(last_seen_seq)`.
    pub fn attach(&self, sink: Arc<dyn PushSink>, replay_after: Option<u64>) {
        self.hub.attach(sink, replay_after);
    }

    /// The seq of the most recently published push (0 before the first).
    ///
    /// This is the snapshot cursor of the attach model (docs/client-server.md
    /// §4): read it BEFORE taking a snapshot, hand it to the client on the RPC
    /// response, and a subsequent `attach(replay_after = Some(seq))` delivers
    /// every event published after the capture exactly once. Events published
    /// between the capture and the snapshot read may already be reflected in
    /// the snapshot AND arrive as pushes — harmless by design: pushes are
    /// re-fetch triggers, not state carriers.
    pub fn last_seq(&self) -> u64 {
        self.hub.state.lock().unwrap().next_seq - 1
    }

    /// Backend subscription — returns a receiver for the Lattice reactor.
    pub(crate) fn subscribe_internal(&self) -> tokio::sync::broadcast::Receiver<BusEvent> {
        self.broadcast.subscribe()
    }

    /// How many backend receivers are live — lets tests await a spawned
    /// subscriber loop deterministically instead of sleeping.
    #[cfg(test)]
    pub(crate) fn receiver_count(&self) -> usize {
        self.broadcast.receiver_count()
    }

    /// Assign a monotonic sequence number and send the event. Fans out to the
    /// ordered push hub (all clients) and the backend broadcast (reactors).
    /// Returns the assigned seq.
    pub fn send(&self, event: BusEvent) -> u64 {
        let label: &'static str = (&event).into();

        // Backend broadcast — reactor picks this up.
        let _ = self.broadcast.send(event.clone());

        // Ordered push hub — every attached client picks this up.
        let seq = self.hub.publish(&event);
        tracing::debug!(seq, event = label, "bus send");
        seq
    }
}

// ─── Actor framework ─────────────────────────────────────────────────────────

/// Contract for per-conversation actors. Each actor declares what events
/// it handles (via `accepts`) and how to spawn itself (via `spawn`).
/// The reactor creates one instance per conversation and routes events
/// through the filter.
pub(crate) trait PerConversationActor {
    fn spawn(id: i64, ctx: AppContext) -> tokio::sync::mpsc::UnboundedSender<BusEvent>;
    fn accepts(event: &BusEvent) -> bool;
}

/// Declare which BusEvent variants an actor handles.
/// Used inside a `PerConversationActor` impl block.
///
/// ```ignore
/// impl PerConversationActor for MyActor {
///     fn spawn(..) { .. }
///     handles![SomeEvent, AnotherEvent];
/// }
/// ```
macro_rules! handles {
    ($($event:ident),* $(,)?) => {
        fn accepts(event: &BusEvent) -> bool {
            matches!(event, $( BusEvent::$event { .. } )|*)
        }
    };
}

/// A routable actor entry: sender + filter.
struct ActorEntry {
    tx: tokio::sync::mpsc::UnboundedSender<BusEvent>,
    accepts: fn(&BusEvent) -> bool,
}

/// Register all per-conversation actor types.
/// Generates `spawn_actor_set` which the reactor calls to create the
/// full set of actors for a new conversation.
macro_rules! register_actors {
    ($($actor:ty),* $(,)?) => {
        fn spawn_actor_set(id: i64, ctx: &AppContext) -> Vec<ActorEntry> {
            vec![$(
                ActorEntry {
                    tx: <$actor as PerConversationActor>::spawn(id, ctx.clone()),
                    accepts: <$actor as PerConversationActor>::accepts,
                },
            )*]
        }
    };
}

// ─── ConversationActor ───────────────────────────────────────────────────────

/// The primary per-conversation actor. A thin event handler that mutates
/// data — the reactive scheduler (spawned alongside) watches data changes
/// and drives turns automatically.
///
/// Owns the provider channel (via lazy `bind()`). The scheduler signals
/// `blocks_ready` when the frontier gate owes a model turn; the actor reads
/// DB, sends `ProviderRequest::Stream`, and the ingestion reader handles
/// responses.
struct ConversationActor {
    id: i64,
    ctx: AppContext,
    mailbox: tokio::sync::mpsc::UnboundedReceiver<BusEvent>,
    write_latched: WriteSignal<bool>,
    read_latched: ReadSignal<bool>,
    blocks_ready: tokio::sync::mpsc::UnboundedReceiver<()>,
    provider_tx: Option<ProviderTx>,
    streaming: bool,
}

impl ConversationActor {
    async fn run(mut self) {
        tracing::info!(conversation_id = self.id, "conversation actor started");
        loop {
            let mut ready = false;
            tokio::select! {
                event = self.mailbox.recv() => {
                    match event {
                        Some(e) => self.handle(e).await,
                        None => break,
                    }
                }
                Some(()) = self.blocks_ready.recv() => {
                    ready = true;
                }
            }
            if ready {
                self.handle_blocks_ready().await;
            }
        }
        tracing::info!(conversation_id = self.id, "conversation actor stopped");
    }

    async fn handle(&mut self, event: BusEvent) {
        let label: &'static str = (&event).into();
        tracing::debug!(conversation_id = self.id, event = label, "actor handle");
        match event {
            BusEvent::DraftPromoted { .. } => self.handle_draft_promoted().await,
            BusEvent::BlocksAppended { blocks, .. } => self.handle_blocks_appended(blocks).await,
            BusEvent::ToolCallReceived { tool_call_id, name, input, .. } => {
                self.handle_tool_call_received(&tool_call_id, &name, &input).await;
            }
            BusEvent::ApprovalSubmitted { request_block_id, decision, system_reason, user_reason, .. } => {
                self.handle_approval_submitted(request_block_id, decision, system_reason, user_reason).await;
            }
            BusEvent::InterruptRequested { .. } => self.handle_interrupt().await,
            BusEvent::UnlatchRequested { .. } | BusEvent::UnlatchAll { .. } => {
                self.handle_unlatch();
            }
            BusEvent::StreamDone { stop_reason, .. } => self.handle_stream_done(stop_reason),
            BusEvent::StreamError { .. } => self.handle_stream_error(),
            BusEvent::StreamClosed { .. } => self.handle_stream_closed(),
            _ => {}
        }
    }

    // ── Event handlers ──────────────────────────────────────────────────

    async fn handle_draft_promoted(&mut self) {
        let store = &self.ctx.store;
        let bus = &self.ctx.bus;

        match store.promote_draft(self.id).await {
            Ok(ids) => {
                tracing::info!(conversation_id = self.id, block_count = ids.len(), "draft promoted");
            }
            Err(e) => {
                tracing::error!(conversation_id = self.id, error = %e, "draft promotion failed");
                bus.send(BusEvent::StreamError {
                    conversation_id: self.id,
                    error: e.to_string(),
                });
                return;
            }
        }

        // Verify the store actually sees the promoted blocks before unlatching.
        match store.list_blocks(self.id).await {
            Ok(blocks) => tracing::info!(conversation_id = self.id, count = blocks.len(), "post-promote list_blocks"),
            Err(e) => tracing::error!(conversation_id = self.id, error = %e, "post-promote list_blocks failed"),
        }

        self.write_latched.set(false);
    }

    async fn handle_blocks_appended(&mut self, blocks: Vec<InputBlock>) {
        tracing::info!(conversation_id = self.id, block_count = blocks.len(), "appending user blocks");
        let store = &self.ctx.store;
        let bus = &self.ctx.bus;

        match store.insert_user_blocks(self.id, blocks).await {
            Ok(ids) => {
                tracing::info!(conversation_id = self.id, count = ids.len(), "user blocks inserted");
                for block_id in ids {
                    bus.send(BusEvent::BlocksChanged {
                        conversation_id: self.id,
                        block_id,
                    });
                }
            }
            Err(e) => {
                tracing::error!(conversation_id = self.id, error = %e, "block insert failed");
                bus.send(BusEvent::StreamError {
                    conversation_id: self.id,
                    error: e.to_string(),
                });
                return;
            }
        }

        self.write_latched.set(false);
    }

    async fn handle_tool_call_received(&self, tool_call_id: &str, name: &str, input: &str) {
        let ctx = self.agency_ctx();
        let registry = &self.ctx.tools;
        match insert_streamed_tool_call(
            &ctx,
            registry,
            self.read_latched.get(),
            tool_call_id.to_string(),
            name.to_owned(),
            input.to_owned(),
            None,
        )
        .await
        {
            Ok(block_id) => {
                tracing::info!(conversation_id = self.id, tool_call_id, name, block_id, "tool call block inserted");
            }
            Err(e) => {
                tracing::error!(conversation_id = self.id, tool_call_id, error = %e, "tool call insert failed");
            }
        }
    }

    async fn handle_approval_submitted(
        &self,
        request_block_id: i64,
        decision: ApprovalChoice,
        system_reason: Option<String>,
        user_reason: Option<String>,
    ) {
        let store = &self.ctx.store;
        match submit_approval(store, self.id, request_block_id, decision, system_reason, user_reason).await {
            Ok(block_id) => {
                tracing::info!(conversation_id = self.id, request_block_id, block_id, ?decision, "approval decision recorded");
            }
            Err(e) => {
                tracing::warn!(conversation_id = self.id, request_block_id, error = %e, "approval decision rejected");
            }
        }
    }

    fn agency_ctx(&self) -> AgencyCtx {
        AgencyCtx {
            conversation_id: self.id,
            store: self.ctx.store.clone(),
            bus: self.ctx.bus.clone(),
        }
    }

    async fn handle_interrupt(&mut self) {
        self.write_latched.set(true);
        self.streaming = false;

        if let Some(tx) = &self.provider_tx {
            let _ = tx.send(ProviderRequest::Interrupt);
        }

        let store = &self.ctx.store;
        let _ = store.insert_status_block(
            self.id, "interrupted".into(), None,
        ).await;

        tracing::info!(conversation_id = self.id, "interrupted, latched");
    }

    fn handle_stream_done(&mut self, stop_reason: Option<StopReason>) {
        // Stop reason is recorded and surfaced data — it drives no
        // continuation; that derives from the ledger via the frontier gate.
        settle_stream_end(&mut self.streaming, &self.write_latched, false);
        tracing::info!(conversation_id = self.id, ?stop_reason, "stream done");
    }

    fn handle_stream_error(&mut self) {
        settle_stream_end(&mut self.streaming, &self.write_latched, true);
        tracing::info!(conversation_id = self.id, "stream error, latched");
    }

    fn handle_stream_closed(&mut self) {
        settle_stream_end(&mut self.streaming, &self.write_latched, false);
        tracing::info!(conversation_id = self.id, "stream closed");
    }

    fn handle_unlatch(&mut self) {
        self.write_latched.set(false);
        tracing::info!(conversation_id = self.id, "unlatched");
    }

    // ── Provider binding + stream dispatch ──────────────────────────────

    /// The scheduler's frontier gate fired — the cursor drained to a
    /// model-owed tail. Lazy-bind the provider if needed, then send the
    /// stream request.
    async fn handle_blocks_ready(&mut self) {
        if self.streaming {
            tracing::debug!(conversation_id = self.id, "handle_blocks_ready: already streaming");
            return;
        }

        let provider_tx = match self.ensure_provider().await {
            Some(tx) => tx,
            None => {
                tracing::warn!(conversation_id = self.id, "handle_blocks_ready: no provider available");
                return;
            }
        };

        // No pending-call guard here: a dangling call parks the cursor and
        // the frontier gate never fires (docs/block-agency.md §4) — this
        // signal only arrives against a complete ledger.
        let store = &self.ctx.store;

        let blocks = match store.list_blocks(self.id).await {
            Ok(b) => b,
            Err(e) => {
                tracing::error!(conversation_id = self.id, error = %e, "handle_blocks_ready: list_blocks failed");
                return;
            }
        };
        if blocks.is_empty() {
            tracing::warn!(conversation_id = self.id, "handle_blocks_ready: list_blocks returned empty");
            return;
        }

        let conv = match store.find_conversation(self.id).await {
            Ok(Some(c)) => c,
            Ok(None) => {
                tracing::warn!(conversation_id = self.id, "handle_blocks_ready: conversation not found");
                return;
            }
            Err(e) => {
                tracing::warn!(conversation_id = self.id, error = ?e, "handle_blocks_ready: find_conversation failed");
                return;
            }
        };

        let tool_defs = self.ctx.tools.definitions();

        if let Err(e) = provider_tx.send(ProviderRequest::Stream {
            blocks,
            model: crate::llm::ModelSelector::Specific(conv.model.external_id),
            tools: tool_defs,
            reasoning: conv.reasoning,
        }) {
            tracing::error!(conversation_id = self.id, error = ?e, "handle_blocks_ready: provider channel closed");
            return;
        }
        self.streaming = true;

        tracing::info!(conversation_id = self.id, "sent stream request to provider");
    }

    /// Ensure we have a bound provider channel. Returns the sender, or
    /// None if binding failed (error is emitted to the bus).
    async fn ensure_provider(&mut self) -> Option<ProviderTx> {
        if let Some(ref tx) = self.provider_tx {
            if !tx.is_closed() {
                return Some(tx.clone());
            }
            // Channel closed — provider task died. Rebind.
            self.provider_tx = None;
        }

        match self.bind_provider().await {
            Ok(tx) => Some(tx),
            Err(e) => {
                tracing::error!(conversation_id = self.id, error = %e, "provider bind failed");
                let bus = &self.ctx.bus;
                bus.send(BusEvent::StreamError {
                    conversation_id: self.id,
                    error: e,
                });
                None
            }
        }
    }

    /// Resolve the provider module, call `bind()`, spawn the ingestion
    /// reader, and cache the sender.
    async fn bind_provider(&mut self) -> Result<ProviderTx, String> {
        let store = &self.ctx.store;
        let registry = self.ctx.registry.get().await;

        let conv = store
            .find_conversation(self.id)
            .await
            .map_err(|e| e.to_string())?
            .ok_or("conversation not found")?;

        let instance = store
            .find_provider_instance(conv.model.provider_id.clone())
            .await
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("provider {} not found", conv.model.provider_id))?;

        let module = registry
            .get(&instance.provider_type)
            .ok_or_else(|| format!("unknown provider type: {}", instance.provider_type))?;

        let mut config = module
            .get_config(conv.model.provider_id.clone())
            .await
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("provider {} config not found", conv.model.provider_id))?;

        let work_dir = std::env::temp_dir()
            .join("ronna-lightspeed")
            .join("providers")
            .join(&instance.name)
            .join(&instance.id)
            .join("workspace");
        std::fs::create_dir_all(&work_dir).map_err(|e| e.to_string())?;
        config["work_dir"] =
            serde_json::Value::String(work_dir.to_string_lossy().into_owned());

        let (provider_tx, provider_rx) = module.bind(self.id, conv.model.provider_id.clone(), config);

        crate::ingestion::spawn_channel(
            self.id,
            self.ctx.clone(),
            provider_rx,
            self.read_latched.clone(),
        );

        self.provider_tx = Some(provider_tx.clone());
        tracing::info!(
            conversation_id = self.id,
            provider_type = instance.provider_type,
            "provider bound"
        );
        Ok(provider_tx)
    }
}

// ─── Reactive scheduler ─────────────────────────────────────────────────────

/// The stream-ending state changes shared by the done/error/closed
/// handlers — the single latch-policy point for stream endings.
/// §5 of docs/block-agency.md (latch ⊥ ledger): a normal stream end
/// releases the streaming flag and NOTHING else — the resting state of a
/// finished conversation is unlatched + ledger owes nothing; continuation
/// is the frontier gate's read, never a re-latch. Only a stream error
/// latches: a request we built wrong fails identically on every retry, so
/// it latches and surfaces instead of auto-retrying.
fn settle_stream_end(streaming: &mut bool, latch: &WriteSignal<bool>, errored: bool) {
    *streaming = false;
    if errored {
        latch.set(true);
    }
}

/// One scheduler tick: rest while latched (the whole ratchet family runs
/// only unlatched — §5), otherwise drive the cursor, signal the actor when
/// the frontier gate owes a turn, and run the redispatch walk — which rides
/// the same tick but is ungated by the model-turn axis, so deferred work
/// resumes even when no turn is owed. Returns the drive's Outcome for the
/// state broadcaster to consume; None when nothing was driven.
pub(crate) async fn scheduler_tick(
    ctx: &AgencyCtx,
    latched: bool,
    blocks_ready: &tokio::sync::mpsc::UnboundedSender<()>,
) -> Option<ratchet::Outcome> {
    if latched {
        return None;
    }
    let outcome = match ratchet::drive(ctx).await {
        Ok(outcome) => {
            tracing::debug!(conversation_id = ctx.conversation_id, ?outcome, "scheduler tick");
            if outcome.owes_turn {
                let _ = blocks_ready.send(());
            }
            Some(outcome)
        }
        Err(e) => {
            tracing::error!(conversation_id = ctx.conversation_id, error = %e, "scheduler: ratchet drive failed");
            None
        }
    };
    if let Err(e) = redispatch::walk(ctx).await {
        tracing::error!(conversation_id = ctx.conversation_id, error = %e, "scheduler: redispatch walk failed");
    }
    outcome
}

/// Insert a streamed tool-call block, then drive its `run()` once — the
/// live-tail drive (docs/block-agency.md §6.1) shared by BOTH insert sites
/// (ingestion for HTTP providers, the actor's ToolCallReceived for
/// subprocess providers): insert-first, then act. Each sibling call emits
/// its wakeup AT INSERT, which is what keeps parallel calls parallel — the
/// cursor's re-drive alone would serialize them behind the first unresolved
/// call. The runner's ledger idempotency collapses the two triggers into
/// one execution. The `interactive` stamp (§2.2) is read off the tool
/// definition here, the one seam with registry access. The drive honors the
/// latch (§5 — a full short-circuit): latched, the block is RECORDED and
/// nothing acts — recording data is not orchestration — and the dangle
/// heals on the next unlatch via the cursor. `replaces_streaming` is the
/// ingestion path's streamed-input tail: the final call block replaces it
/// in the same transaction (streaming blocks are ephemeral); the actor's
/// subprocess path, which never opens one, passes None.
pub(crate) async fn insert_streamed_tool_call(
    ctx: &AgencyCtx,
    registry: &ToolRegistry,
    latched: bool,
    tool_call_id: String,
    name: String,
    input: String,
    replaces_streaming: Option<i64>,
) -> Result<i64, StoreError> {
    let interactive = registry.get(&name).is_some_and(|handler| handler.interactive());
    let block_id = ctx
        .store
        .insert_tool_call_block(
            ctx.conversation_id,
            Role::Assistant,
            tool_call_id,
            name,
            input,
            interactive,
            replaces_streaming,
        )
        .await?;
    if latched {
        return Ok(block_id);
    }
    if let Some(block) = ctx.store.find_block(block_id).await? {
        let _ = BlockKind::from_block(&block).run(ctx).await?;
    }
    Ok(block_id)
}

/// The approval submit step (docs/block-agency.md §7 step 2):
/// conditional-append the decision — append-if-undecided, the loser of a
/// race gets a clean error — and, on denied, resolve the originating call
/// with its tool error in the SAME atomic step, so the walk never runs a
/// denied body and the model reads who denied and why.
pub(crate) async fn submit_approval(
    store: &Store,
    conversation_id: i64,
    request_block_id: i64,
    decision: ApprovalChoice,
    system_reason: Option<String>,
    user_reason: Option<String>,
) -> Result<i64, StoreError> {
    let denial_error = matches!(decision, ApprovalChoice::Denied)
        .then(|| crate::agency::denial_error_text(system_reason.as_deref(), user_reason.as_deref()));
    store
        .insert_approval_decision_block(
            conversation_id,
            request_block_id,
            decision,
            system_reason,
            user_reason,
            denial_error,
        )
        .await
}

/// Turn scheduler — the SINGLE ratchet driver for its conversation. Two
/// concurrent drivers would double-run `run()` side effects, so the state
/// broadcaster never drives: it consumes the Outcome this loop publishes
/// through `write_outcome`. The actor checks its own `streaming` flag to
/// prevent duplicate requests.
async fn run_scheduler(
    conv_id: i64,
    app: AppContext,
    read_latched: ReadSignal<bool>,
    blocks_ready: tokio::sync::mpsc::UnboundedSender<()>,
    write_outcome: WriteSignal<Option<ratchet::Outcome>>,
) {
    let ctx = AgencyCtx {
        conversation_id: conv_id,
        store: app.store.clone(),
        bus: app.bus.clone(),
    };
    let db_changes = app.store.changes.watcher();

    reactive! {
        let latched = read_latched.get();
        db_changes.react();

        if let Some(outcome) = scheduler_tick(&ctx, latched, &blocks_ready).await {
            write_outcome.set_if_changed(Some(outcome));
        }
    }
}

/// State broadcaster — emits `ConversationState` whenever the latch or the
/// scheduler's published drive Outcome changes. Read-only by design: it
/// never drives the ratchet (the scheduler is the single driver). work_due
/// = the frontier owes a turn or the cursor is parked (§10); a latched
/// conversation is not driven, so work_due holds the last unlatched
/// derivation — false until the first drive.
async fn run_state_broadcaster(
    conv_id: i64,
    app: AppContext,
    read_latched: ReadSignal<bool>,
    read_outcome: ReadSignal<Option<ratchet::Outcome>>,
) {
    let bus = &app.bus;

    reactive! {
        let latched = read_latched.get();
        let outcome = read_outcome.get();
        let work_due = outcome.is_some_and(|o| o.owes_turn || o.parked);
        let awaiting = outcome.and_then(|o| o.awaiting);

        bus.send(BusEvent::ConversationState {
            conversation_id: conv_id,
            latched,
            work_due,
            awaiting,
        });
    }
}

impl PerConversationActor for ConversationActor {
    fn spawn(id: i64, ctx: AppContext) -> tokio::sync::mpsc::UnboundedSender<BusEvent> {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let (read_latched, write_latched) = create_signal(true);

        let (blocks_ready_tx, blocks_ready_rx) = tokio::sync::mpsc::unbounded_channel();
        let (read_outcome, write_outcome) = create_signal(None::<ratchet::Outcome>);

        let scheduler = tokio::spawn(run_scheduler(
            id,
            ctx.clone(),
            read_latched.clone(),
            blocks_ready_tx,
            write_outcome,
        ));
        let tool_handles = tools::spawn_pipeline(id, ctx.clone(), read_latched.clone());
        let state_broadcaster = tokio::spawn(run_state_broadcaster(
            id,
            ctx.clone(),
            read_latched.clone(),
            read_outcome,
        ));
        // The metadata subsystem rides the SAME latch signal: a latched
        // conversation drives neither ledger (docs/block-agency.md §5, §8).
        let metadata_handles = crate::metadata::spawn(id, ctx.clone(), read_latched.clone());

        let actor = ConversationActor {
            id,
            ctx,
            mailbox: rx,
            write_latched,
            read_latched,
            blocks_ready: blocks_ready_rx,
            provider_tx: None,
            streaming: false,
        };
        tokio::spawn(async move {
            actor.run().await;
            scheduler.abort();
            state_broadcaster.abort();
            for h in metadata_handles.iter().chain(&tool_handles) {
                h.abort();
            }
        });

        tx
    }

    handles![
        DraftPromoted, BlocksAppended, ToolCallReceived, ApprovalSubmitted,
        InterruptRequested, UnlatchRequested, UnlatchAll,
        StreamDone, StreamError, StreamClosed,
    ];
}

// ─── Actor registration + Reactor ────────────────────────────────────────────

register_actors![ConversationActor];

/// Lattice reactor — the central reactive dispatcher.
///
/// Subscribes to the EventBus broadcast channel and routes events to
/// per-conversation actor sets. Each conversation lazily spawns one instance
/// of every registered actor type. Events are filtered through each actor's
/// `accepts` gate — actors only receive events they declared interest in.
pub fn spawn_reactor(ctx: AppContext) {
    let mut rx = ctx.bus.subscribe_internal();
    let watcher_ctx = ctx.clone();

    tokio::spawn(async move {
        let mut routes: HashMap<i64, Vec<ActorEntry>> = HashMap::new();

        loop {
            match rx.recv().await {
                Ok(event) => {
                    let label: &'static str = (&event).into();
                    tracing::debug!(event = label, conv = ?event.conversation_id(), "reactor recv");
                    route_event(&ctx, &mut routes, event);
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                    tracing::warn!(skipped = n, "reactor lagged — events dropped");
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                    tracing::info!("reactor shutting down — bus closed");
                    break;
                }
            }
        }
    });

    spawn_block_watcher(watcher_ctx.clone());
    spawn_conversations_watcher(watcher_ctx.clone());
    spawn_settings_reactor(watcher_ctx);
}

/// Conversations watcher — emits `ConversationsChanged` when the
/// `conversations` table mutates. The frontend uses this as a single
/// trigger to refetch the conversation list; no per-row payload needed.
fn spawn_conversations_watcher(ctx: AppContext) {
    let db_changes = ctx.store.changes.consumer();
    let bus = ctx.bus.clone();

    tokio::spawn(async move {
        reactive!(db_changes, change, {
            if change.table == "conversations" {
                bus.send(BusEvent::ConversationsChanged {});
            }
        });
    });
}

/// Settings reactor — rebuilds virtual search providers when model providers change.
/// Listens for `ProvidersChanged`, rebuilds from current DB state, emits `SearchProvidersChanged`.
fn spawn_settings_reactor(ctx: AppContext) {
    let mut rx = ctx.bus.subscribe_internal();

    tokio::spawn(async move {
        loop {
            match rx.recv().await {
                Ok(BusEvent::ProvidersChanged { .. }) => {
                    let store = &ctx.store;
                    let registry = ctx.registry.get().await;
                    let search_reg = ctx.search.get().await;
                    let bus = &ctx.bus;

                    let instances = store.list_provider_instances().await.unwrap_or_default();
                    let mut virtual_providers = Vec::new();
                    for inst in &instances {
                        if let Some(module) = registry.get(&inst.provider_type) {
                            if let Ok(Some(config)) = module.get_config(inst.id.clone()).await {
                                if let Some(sp) = module.search_provider(&inst.id, &config) {
                                    virtual_providers.push(sp);
                                }
                            }
                        }
                    }
                    search_reg.refresh_virtual(virtual_providers);
                    bus.send(BusEvent::SearchProvidersChanged {});
                    tracing::info!("settings reactor: virtual search providers rebuilt");
                }
                Ok(BusEvent::SearchProvidersChanged { .. }) => {
                    let store = &ctx.store;
                    let search_reg = ctx.search.get().await;

                    if let Ok(search_store) = crate::search::store::SearchStore::new(store.tx()).await {
                        if let Ok(rows) = search_store.list().await {
                            // Rebuild all dedicated providers from DB
                            search_reg.clear_dedicated();
                            for row in rows {
                                if let Some(ref key) = row.api_key {
                                    match row.provider_type.as_str() {
                                        "serper" => {
                                            search_reg.register_dedicated(
                                                crate::search::serper::SerperProvider::new(&row.id, key.clone()),
                                            );
                                        }
                                        "langsearch" => {
                                            search_reg.register_dedicated(
                                                crate::search::langsearch::LangSearchProvider::new(&row.id, key.clone()),
                                            );
                                        }
                                        _ => {}
                                    }
                                }
                            }
                            tracing::info!("settings reactor: dedicated search providers rebuilt");
                        }
                    }
                }
                Ok(_) => {}
                Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                    tracing::warn!(skipped = n, "settings reactor lagged");
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });
}

/// Block watcher — emits `BlocksChanged` when block-related tables change.
/// Runs globally (not per-conversation). The update hook provides the rowid,
/// and we resolve conversation_id from the DB.
fn spawn_block_watcher(ctx: AppContext) {
    let db_changes = ctx.store.changes.consumer();
    let store = ctx.store.clone();
    let bus = ctx.bus.clone();

    tokio::spawn(async move {
        reactive!(db_changes, change, {
            if change.table == "blocks" || change.table == "conversation_blocks"
                || change.table == "block_text" || change.table == "block_thinking"
                || change.table == "block_code" || change.table == "block_tool_call"
                || change.table == "block_tool_result" || change.table == "block_status"
            {
                let block_id = if change.table == "conversation_blocks" {
                    // For junction table changes, the rowid IS the junction row,
                    // but we need the block_id. Query it.
                    let rowid = change.rowid;
                    match store.run(move |conn| {
                        use rusqlite::OptionalExtension;
                        conn.query_row(
                            "SELECT block_id FROM conversation_blocks WHERE id = ?1",
                            [rowid],
                            |row| row.get::<_, i64>(0),
                        ).optional().map_err(Into::into)
                    }).await {
                        Ok(Some(id)) => id,
                        _ => continue,
                    }
                } else if change.table == "blocks" {
                    change.rowid
                } else {
                    // Content tables: block_id is the PK (= rowid)
                    change.rowid
                };

                match store.conversation_for_block(block_id).await {
                    Ok(Some(conversation_id)) => {
                        tracing::info!(conversation_id, block_id, change_table = %change.table, change_rowid = change.rowid, "block watcher: BlocksChanged");
                        bus.send(BusEvent::BlocksChanged {
                            conversation_id,
                            block_id,
                        });
                    }
                    Ok(None) => {
                        tracing::warn!(block_id, change_table = %change.table, change_rowid = change.rowid, "block watcher: no conversation found for block");
                    }
                    Err(e) => {
                        tracing::warn!(block_id, change_table = %change.table, change_rowid = change.rowid, error = %e, "block watcher: conversation_for_block failed");
                    }
                }
            }
        });
    });
}

/// Route a single event to the appropriate actor(s).
///
/// Conversation-scoped events are dispatched by conversation_id.
/// Global events (conversation_id = None) are broadcast to all actor sets.
/// Within each set, events are filtered through each actor's `accepts` gate.
fn route_event(
    ctx: &AppContext,
    routes: &mut HashMap<i64, Vec<ActorEntry>>,
    event: BusEvent,
) {
    match event.conversation_id() {
        Some(conv_id) => {
            let actors = routes
                .entry(conv_id)
                .or_insert_with(|| spawn_actor_set(conv_id, ctx));
            for actor in actors.iter() {
                if (actor.accepts)(&event) {
                    let _ = actor.tx.send(event.clone());
                }
            }
        }
        None => {
            for actors in routes.values() {
                for actor in actors.iter() {
                    if (actor.accepts)(&event) {
                        let _ = actor.tx.send(event.clone());
                    }
                }
            }
        }
    }
}

// The frontend-facing intent operations (subscribe_event_bus, promote_draft,
// append_user_message, fork_and_send, interrupt_conversation,
// submit_approval_decision, unlatch_conversation, unlatch_all) translate a
// client request into a `bus.send` (or a `store.fork_continuation` +
// `bus.send`). Their single implementation lives in `crate::api`; both
// transports — the desktop shell's `#[tauri::command]`s and the WS RPC
// dispatcher (`server::rpc`) — are thin adapters over it. This module exposes
// only the primitives: the `EventBus`, the store, and `submit_approval` for
// the approval-decision path.

/// Test group G (docs/block-agency.md §12): latch orthogonality — a latched
/// conversation is never driven, and a normal stream end never re-latches.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::agency::ratchet::oracle::Oracle;

    #[tokio::test]
    async fn latched_conversation_is_never_driven() {
        let mut o = Oracle::new().await;
        o.user_text("hi").await;
        o.call("c1").await;

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        assert_eq!(scheduler_tick(&o.ctx, true, &tx).await, None);

        assert!(rx.try_recv().is_err(), "no blocks_ready while latched");
        o.expect_silence(); // ratchet not invoked — no wakeup emitted
        assert_eq!(o.cursor().await, 0, "nothing persisted while latched");
    }

    #[tokio::test]
    async fn unlatched_tick_drives_and_signals_the_owed_turn() {
        let mut o = Oracle::new().await;
        let user = o.user_text("hi").await;

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let outcome = scheduler_tick(&o.ctx, false, &tx).await.unwrap();
        assert!(outcome.owes_turn);
        assert_eq!(outcome.cursor, user);
        assert!(rx.try_recv().is_ok(), "the gate firing signals the actor");
        o.expect_silence();
    }

    #[tokio::test]
    async fn unlatched_tick_parks_without_signalling() {
        let mut o = Oracle::new().await;
        o.user_text("hi").await;
        o.call("c1").await;

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let outcome = scheduler_tick(&o.ctx, false, &tx).await.unwrap();
        assert!(outcome.parked);
        assert!(!outcome.owes_turn);
        assert!(rx.try_recv().is_err(), "a parked drive never signals a turn");
        o.expect_wakeup("c1");
    }

    /// §5/§6.1: the live-tail drive honors the latch — latched, the streamed
    /// call block is RECORDED (data, not orchestration) but nothing acts: no
    /// wakeup, no cursor movement. The dangle heals on the next unlatch.
    #[tokio::test]
    async fn latched_live_tail_records_the_block_and_drives_nothing() {
        let mut o = Oracle::new().await;
        o.user_text("go").await;

        let registry = tools::ToolRegistry::new();
        let block_id = insert_streamed_tool_call(
            &o.ctx,
            &registry,
            true,
            "raced".into(),
            "read_file".into(),
            "{}".into(),
            None,
        )
        .await
        .unwrap();

        assert!(o.ledger_ids().await.contains(&block_id), "the block IS recorded");
        o.expect_silence();
        assert_eq!(o.cursor().await, 0, "the cursor never moves while latched");
    }

    /// §5: a normal stream end (done or closed) never re-latches. The
    /// done/closed handlers delegate here with errored = false, so after
    /// handle_stream_done(end_turn) the latch signal is unchanged.
    #[test]
    fn stream_done_never_relatches() {
        let (latched, write_latched) = create_signal(false);
        let mut streaming = true;
        settle_stream_end(&mut streaming, &write_latched, false);
        assert!(!streaming, "the streaming flag is released");
        assert!(!latched.get(), "the latch is untouched — no unlatch-dance needed");
    }

    /// §5: a stream error IS a latch mover — a request we built wrong fails
    /// identically on every retry, so it latches and surfaces.
    #[test]
    fn stream_error_latches() {
        let (latched, write_latched) = create_signal(false);
        let mut streaming = true;
        settle_stream_end(&mut streaming, &write_latched, true);
        assert!(!streaming);
        assert!(latched.get());
    }

    /// A misbehaving sink that panics inside `deliver` must not poison the hub
    /// lock (§4): the panic is caught, that sink is pruned, and every
    /// well-behaved sink plus every later publish keep working. Without the
    /// isolation, the `std::sync::Mutex` would poison and every subsequent
    /// `bus.send()` anywhere in the process would panic on `.lock().unwrap()`.
    #[test]
    fn a_panicking_sink_is_pruned_and_never_poisons_the_bus() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct PanicSink;
        impl PushSink for PanicSink {
            fn deliver(&self, _: &PushEnvelope) -> bool {
                panic!("sink blew up");
            }
        }

        struct CountingSink(Arc<AtomicUsize>);
        impl PushSink for CountingSink {
            fn deliver(&self, _: &PushEnvelope) -> bool {
                self.0.fetch_add(1, Ordering::SeqCst);
                true
            }
        }

        let bus = EventBus::new();
        let count = Arc::new(AtomicUsize::new(0));
        bus.attach(Arc::new(PanicSink), None);
        bus.attach(Arc::new(CountingSink(count.clone())), None);

        let event = || BusEvent::BlocksChanged { conversation_id: 1, block_id: 1 };
        // First publish prunes the panicking sink; the good sink still receives.
        bus.send(event());
        // Second publish proves the lock was not poisoned by the first.
        bus.send(event());

        assert_eq!(count.load(Ordering::SeqCst), 2, "the good sink received both");
        assert_eq!(bus.last_seq(), 2, "the bus kept assigning seqs — no poison");
    }
}
