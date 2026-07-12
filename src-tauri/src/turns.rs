use std::collections::HashMap;
use std::sync::Mutex;

use tauri::Manager;

use crate::agency::{ratchet, redispatch, Agency, AgencyCtx, BlockKind};
use crate::chat::{ApprovalChoice, BusEvent, InputBlock, Role};
use crate::llm::{ProviderRegistry, ProviderRequest, ProviderTx};
use crate::llm::types::StopReason;
use crate::reactive;
use crate::reactivity::{create_signal, ReadSignal, WriteSignal};
use crate::store::{Store, StoreError};
use crate::tools;

/// Global event bus — dual-fan-out to frontend (IPC) and backend (broadcast).
///
/// The frontend subscribes once at startup via `subscribe_event_bus`.
/// The Lattice reactor subscribes internally via `subscribe_internal`.
/// Any backend component can push typed events through `send`, which
/// fans out to both channels. Events are multiplexed by conversation ID.
pub struct EventBus {
    ipc: Mutex<Option<tauri::ipc::Channel<serde_json::Value>>>,
    broadcast: tokio::sync::broadcast::Sender<BusEvent>,
    seq: std::sync::atomic::AtomicU64,
}

impl EventBus {
    pub fn new() -> Self {
        let (tx, _) = tokio::sync::broadcast::channel(256);
        Self {
            ipc: Mutex::new(None),
            broadcast: tx,
            seq: std::sync::atomic::AtomicU64::new(1),
        }
    }

    pub(crate) fn subscribe(&self, channel: tauri::ipc::Channel<serde_json::Value>) {
        *self.ipc.lock().unwrap() = Some(channel);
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

    /// Assign a monotonic sequence number and send the event.
    /// Fans out to frontend (IPC) and backend (broadcast). Returns the assigned seq.
    pub fn send(&self, event: BusEvent) -> u64 {
        let seq = self.seq.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let label: &'static str = (&event).into();
        tracing::debug!(seq, event = label, "bus send");

        // Backend broadcast — reactor picks this up
        let _ = self.broadcast.send(event.clone());

        // Frontend IPC — webview picks this up
        if let Some(ch) = self.ipc.lock().unwrap().as_ref() {
            match serde_json::to_value(&event) {
                Ok(mut json) => {
                    json["seq"] = serde_json::Value::Number(seq.into());
                    let nanos = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_nanos() as u64;
                    json["ts"] = serde_json::Value::Number(nanos.into());
                    if let Err(e) = ch.send(json) {
                        tracing::warn!(error = %e, seq, "event bus: send failed");
                    }
                }
                Err(e) => {
                    tracing::error!(error = %e, "event bus: serialization failed");
                }
            }
        }
        seq
    }
}

// ─── Actor framework ─────────────────────────────────────────────────────────

/// Contract for per-conversation actors. Each actor declares what events
/// it handles (via `accepts`) and how to spawn itself (via `spawn`).
/// The reactor creates one instance per conversation and routes events
/// through the filter.
pub(crate) trait PerConversationActor {
    fn spawn(id: i64, app: tauri::AppHandle) -> tokio::sync::mpsc::UnboundedSender<BusEvent>;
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
        fn spawn_actor_set(id: i64, app: &tauri::AppHandle) -> Vec<ActorEntry> {
            vec![$(
                ActorEntry {
                    tx: <$actor as PerConversationActor>::spawn(id, app.clone()),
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
    app: tauri::AppHandle,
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
        let store = self.app.state::<Store>();
        let bus = self.app.state::<std::sync::Arc<EventBus>>();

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
        let store = self.app.state::<Store>();
        let bus = self.app.state::<std::sync::Arc<EventBus>>();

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
        let registry = self.app.state::<tools::ToolRegistry>();
        match insert_streamed_tool_call(
            &ctx,
            &registry,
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
        let store = self.app.state::<Store>();
        match submit_approval(&store, self.id, request_block_id, decision, system_reason, user_reason).await {
            Ok(block_id) => {
                tracing::info!(conversation_id = self.id, request_block_id, block_id, ?decision, "approval decision recorded");
            }
            Err(e) => {
                tracing::warn!(conversation_id = self.id, request_block_id, error = %e, "approval decision rejected");
            }
        }
    }

    fn agency_ctx(&self) -> AgencyCtx {
        let store = self.app.state::<Store>();
        let bus = self.app.state::<std::sync::Arc<EventBus>>();
        AgencyCtx {
            conversation_id: self.id,
            store: store.inner().clone(),
            bus: bus.inner().clone(),
        }
    }

    async fn handle_interrupt(&mut self) {
        self.write_latched.set(true);
        self.streaming = false;

        if let Some(tx) = &self.provider_tx {
            let _ = tx.send(ProviderRequest::Interrupt);
        }

        let store = self.app.state::<Store>();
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
        let store = self.app.state::<Store>();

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

        let tool_defs = self.app.state::<tools::ToolRegistry>().definitions();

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
                let bus = self.app.state::<std::sync::Arc<EventBus>>();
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
        let store = self.app.state::<Store>();
        let deferred_registry = self.app.state::<crate::deferred::Deferred<ProviderRegistry>>();
        let registry = deferred_registry.get().await;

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
            self.app.clone(),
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
pub(crate) async fn insert_streamed_tool_call<R: tauri::Runtime>(
    ctx: &AgencyCtx,
    registry: &tools::ToolRegistry<R>,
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
    app: tauri::AppHandle,
    read_latched: ReadSignal<bool>,
    blocks_ready: tokio::sync::mpsc::UnboundedSender<()>,
    write_outcome: WriteSignal<Option<ratchet::Outcome>>,
) {
    let store = app.state::<Store>();
    let bus = app.state::<std::sync::Arc<EventBus>>();
    let ctx = AgencyCtx {
        conversation_id: conv_id,
        store: store.inner().clone(),
        bus: bus.inner().clone(),
    };
    let db_changes = store.changes.watcher();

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
    app: tauri::AppHandle,
    read_latched: ReadSignal<bool>,
    read_outcome: ReadSignal<Option<ratchet::Outcome>>,
) {
    let bus = app.state::<std::sync::Arc<EventBus>>();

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
    fn spawn(id: i64, app: tauri::AppHandle) -> tokio::sync::mpsc::UnboundedSender<BusEvent> {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let (read_latched, write_latched) = create_signal(true);

        let (blocks_ready_tx, blocks_ready_rx) = tokio::sync::mpsc::unbounded_channel();
        let (read_outcome, write_outcome) = create_signal(None::<ratchet::Outcome>);

        let scheduler = tokio::spawn(run_scheduler(
            id,
            app.clone(),
            read_latched.clone(),
            blocks_ready_tx,
            write_outcome,
        ));
        let tool_handles = tools::spawn_pipeline(id, app.clone(), read_latched.clone());
        let state_broadcaster = tokio::spawn(run_state_broadcaster(
            id,
            app.clone(),
            read_latched.clone(),
            read_outcome,
        ));
        // The metadata subsystem rides the SAME latch signal: a latched
        // conversation drives neither ledger (docs/block-agency.md §5, §8).
        let metadata_handles = crate::metadata::spawn(id, app.clone(), read_latched.clone());

        let actor = ConversationActor {
            id,
            app,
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
pub(crate) fn spawn_reactor(app: tauri::AppHandle) {
    let bus = app.state::<std::sync::Arc<EventBus>>();
    let mut rx = bus.subscribe_internal();
    let watcher_app = app.clone();

    tauri::async_runtime::spawn(async move {
        let mut routes: HashMap<i64, Vec<ActorEntry>> = HashMap::new();

        loop {
            match rx.recv().await {
                Ok(event) => {
                    let label: &'static str = (&event).into();
                    tracing::debug!(event = label, conv = ?event.conversation_id(), "reactor recv");
                    route_event(&app, &mut routes, event);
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

    spawn_block_watcher(watcher_app.clone());
    spawn_conversations_watcher(watcher_app.clone());
    spawn_settings_reactor(watcher_app);
}

/// Conversations watcher — emits `ConversationsChanged` when the
/// `conversations` table mutates. The frontend uses this as a single
/// trigger to refetch the conversation list; no per-row payload needed.
fn spawn_conversations_watcher(app: tauri::AppHandle) {
    let store = app.state::<crate::store::Store>();
    let bus = app.state::<std::sync::Arc<EventBus>>();
    let db_changes = store.changes.consumer();
    let bus = bus.inner().clone();

    tauri::async_runtime::spawn(async move {
        reactive!(db_changes, change, {
            if change.table == "conversations" {
                bus.send(BusEvent::ConversationsChanged {});
            }
        });
    });
}

/// Settings reactor — rebuilds virtual search providers when model providers change.
/// Listens for `ProvidersChanged`, rebuilds from current DB state, emits `SearchProvidersChanged`.
fn spawn_settings_reactor(app: tauri::AppHandle) {
    use tauri::Manager;

    let bus = app.state::<std::sync::Arc<EventBus>>();
    let mut rx = bus.subscribe_internal();

    tauri::async_runtime::spawn(async move {
        loop {
            match rx.recv().await {
                Ok(BusEvent::ProvidersChanged { .. }) => {
                    let store = app.state::<Store>();
                    let registry = app.state::<crate::deferred::Deferred<crate::llm::ProviderRegistry>>();
                    let search_registry = app.state::<crate::deferred::Deferred<crate::search::SearchRegistry>>();
                    let bus = app.state::<std::sync::Arc<EventBus>>();

                    let registry = registry.get().await;
                    let search_reg = search_registry.get().await;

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
                    let store = app.state::<Store>();
                    let search_registry = app.state::<crate::deferred::Deferred<crate::search::SearchRegistry>>();
                    let search_reg = search_registry.get().await;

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
fn spawn_block_watcher(app: tauri::AppHandle) {
    let store = app.state::<crate::store::Store>();
    let bus = app.state::<std::sync::Arc<EventBus>>();
    let db_changes = store.changes.consumer();
    let store = store.inner().clone();
    let bus = bus.inner().clone();

    tauri::async_runtime::spawn(async move {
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
    app: &tauri::AppHandle,
    routes: &mut HashMap<i64, Vec<ActorEntry>>,
    event: BusEvent,
) {
    match event.conversation_id() {
        Some(conv_id) => {
            let actors = routes
                .entry(conv_id)
                .or_insert_with(|| spawn_actor_set(conv_id, app));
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

#[tauri::command]
pub(crate) fn subscribe_event_bus(
    channel: tauri::ipc::Channel<serde_json::Value>,
    bus: tauri::State<'_, std::sync::Arc<EventBus>>,
) {
    bus.subscribe(channel);
    tracing::info!("event bus: subscriber connected");
}

/// IPC: interrupt the active stream on a conversation.
///
/// Pure intent — emits `InterruptRequested` on the bus. The conversation
/// actor handles graceful vs hard abort based on provider capabilities.
#[tauri::command]
pub(crate) fn interrupt_conversation(
    conversation_id: i64,
    bus: tauri::State<'_, std::sync::Arc<EventBus>>,
) -> Result<(), String> {
    bus.send(BusEvent::InterruptRequested { conversation_id });
    Ok(())
}

/// IPC: unlatch a single conversation so it can process events.
#[tauri::command]
pub(crate) fn unlatch_conversation(
    conversation_id: i64,
    bus: tauri::State<'_, std::sync::Arc<EventBus>>,
) -> Result<(), String> {
    bus.send(BusEvent::UnlatchRequested { conversation_id });
    Ok(())
}

/// IPC: unlatch all conversations at once.
#[tauri::command]
pub(crate) fn unlatch_all(
    bus: tauri::State<'_, std::sync::Arc<EventBus>>,
) -> Result<(), String> {
    bus.send(BusEvent::UnlatchAll {});
    Ok(())
}

/// IPC: submit the human's decision on an approval request.
///
/// Pure intent — emits `ApprovalSubmitted` on the bus. The conversation
/// actor validates the request and appends the decision (and, on denied,
/// the originating call's tool error); the redispatch walk picks up an
/// approved route on the next tick.
#[tauri::command]
pub(crate) fn submit_approval_decision(
    conversation_id: i64,
    request_block_id: i64,
    decision: ApprovalChoice,
    system_reason: Option<String>,
    user_reason: Option<String>,
    bus: tauri::State<'_, std::sync::Arc<EventBus>>,
) -> Result<(), String> {
    bus.send(BusEvent::ApprovalSubmitted {
        conversation_id,
        request_block_id,
        decision,
        system_reason,
        user_reason,
    });
    Ok(())
}

/// IPC: promote a saved draft and start the turn loop.
///
/// Pure intent — emits `DraftPromoted` on the bus. The conversation actor
/// handles the actual promotion, block creation, and stream start.
#[tauri::command]
pub(crate) fn promote_draft(
    conversation_id: i64,
    bus: tauri::State<'_, std::sync::Arc<EventBus>>,
) -> Result<(), String> {
    bus.send(BusEvent::DraftPromoted { conversation_id });
    Ok(())
}

/// IPC: append user blocks directly (bypasses draft system).
///
/// Pure intent — emits `BlocksAppended` on the bus. The conversation actor
/// handles insertion and stream start.
#[tauri::command]
pub(crate) fn append_user_message(
    conversation_id: i64,
    blocks: Vec<InputBlock>,
    bus: tauri::State<'_, std::sync::Arc<EventBus>>,
) -> Result<(), String> {
    bus.send(BusEvent::BlocksAppended {
        conversation_id,
        blocks,
    });
    Ok(())
}

/// IPC: fork a conversation at a user-message group.
///
/// `block_id` identifies any block inside the target user message; the
/// store walks role-contiguous group bounds internally. `edit` (when
/// present) replaces the group's blocks; `new_thread` makes a parentless
/// fork with the group deep-copied. The store runs the whole fork in one
/// transaction, and the scheduler picks up the new conversation via the
/// db update_hook.
#[tauri::command]
pub(crate) async fn fork_and_send(
    conversation_id: i64,
    block_id: i64,
    edit: Option<Vec<InputBlock>>,
    new_thread: Option<bool>,
    provider_id: Option<String>,
    external_id: Option<String>,
    display_name: Option<String>,
    vendor: Option<String>,
    reasoning: Option<String>,
    store: tauri::State<'_, Store>,
    bus: tauri::State<'_, std::sync::Arc<EventBus>>,
) -> Result<(), String> {
    use crate::store::conversations::{Continuation, ModelOverride};

    let model = ModelOverride {
        provider_id,
        external_id,
        display_name,
        vendor,
        search_provider_key: None,
        reasoning,
    };
    let continuation = match (edit, new_thread.unwrap_or(false)) {
        (Some(blocks), false) => Continuation::Edit(blocks),
        (None, false) => Continuation::Rerun,
        (None, true) => Continuation::NewThread,
        (Some(_), true) => return Err("edit + new_thread not supported".into()),
    };

    let fork_id = store
        .fork_continuation(conversation_id, block_id, continuation, model)
        .await
        .map_err(|e| e.to_string())?;

    bus.send(BusEvent::ConversationCreated { conversation_id: fork_id });
    // Forks are born with blocks already in the DB; the actor needs to be
    // unlatched so the scheduler's ratchet can drive the fork's tail and
    // start streaming. (Normal empty conversations rely on
    // DraftPromoted/BlocksAppended to unlatch; forks skip that step.)
    bus.send(BusEvent::UnlatchRequested { conversation_id: fork_id });
    Ok(())
}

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

        let registry = tools::ToolRegistry::<tauri::Wry>::new();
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
}
