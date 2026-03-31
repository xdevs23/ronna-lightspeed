use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use futures::StreamExt;
use tauri::Manager;

use crate::chat::{self, BusEvent, InputBlock, Role};
use crate::llm::{self, ProviderRegistry, ProviderRequest, ProviderTx};
use crate::llm::types::StopReason;
use crate::reactive;
use crate::reactivity::{create_signal, ReadSignal, WriteSignal};
use crate::store::Store;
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
/// `blocks_ready` when unanswered blocks exist; the actor reads DB, sends
/// `ProviderRequest::Stream`, and the ingestion reader handles responses.
struct ConversationActor {
    id: i64,
    app: tauri::AppHandle,
    mailbox: tokio::sync::mpsc::UnboundedReceiver<BusEvent>,
    write_latched: WriteSignal<bool>,
    read_latched: ReadSignal<bool>,
    blocks_ready: Arc<tokio::sync::Notify>,
    provider_tx: Option<ProviderTx>,
    streaming: bool,
}

impl ConversationActor {
    async fn run(mut self) {
        tracing::info!(conversation_id = self.id, "conversation actor started");
        loop {
            tokio::select! {
                event = self.mailbox.recv() => {
                    match event {
                        Some(e) => self.handle(e).await,
                        None => break,
                    }
                }
                _ = self.blocks_ready.notified() => {
                    self.handle_blocks_ready().await;
                }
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

        self.write_latched.set(false);
    }

    async fn handle_blocks_appended(&mut self, blocks: Vec<InputBlock>) {
        tracing::info!(conversation_id = self.id, block_count = blocks.len(), "appending user blocks");
        let store = self.app.state::<Store>();
        let bus = self.app.state::<std::sync::Arc<EventBus>>();

        match store.insert_user_blocks(self.id, blocks).await {
            Ok(ids) => {
                tracing::info!(conversation_id = self.id, count = ids.len(), "user blocks inserted");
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
        let store = self.app.state::<Store>();
        let tool_call_id = tool_call_id.to_string();

        let _ = store.insert_tool_call_block(
            self.id, Role::Assistant,
            tool_call_id.clone(), name.to_owned(), input.to_owned(),
        ).await;

        tracing::info!(conversation_id = self.id, tool_call_id = %tool_call_id, name, "tool call block inserted");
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
        match stop_reason {
            Some(StopReason::ToolUse) => {
                tracing::info!(conversation_id = self.id, "stream done (tool_use), awaiting tool results");
            }
            _ => {
                self.streaming = false;
                self.write_latched.set(true);
                tracing::info!(conversation_id = self.id, ?stop_reason, "stream done, latched");
            }
        }
    }

    fn handle_stream_error(&mut self) {
        self.streaming = false;
        self.write_latched.set(true);
        tracing::info!(conversation_id = self.id, "stream error, latched");
    }

    fn handle_stream_closed(&mut self) {
        self.streaming = false;
        tracing::info!(conversation_id = self.id, "stream closed");
    }

    fn handle_unlatch(&mut self) {
        self.write_latched.set(false);
        tracing::info!(conversation_id = self.id, "unlatched");
    }

    // ── Provider binding + stream dispatch ──────────────────────────────

    /// Scheduler signaled that unanswered blocks exist.
    /// Lazy-bind the provider if needed, then send the stream request.
    async fn handle_blocks_ready(&mut self) {
        if self.streaming {
            return;
        }

        let provider_tx = match self.ensure_provider().await {
            Some(tx) => tx,
            None => return,
        };

        let store = self.app.state::<Store>();
        let blocks = store.list_blocks(self.id).await.unwrap_or_default();
        if blocks.is_empty() {
            return;
        }

        let conv = match store.find_conversation(self.id).await {
            Ok(Some(c)) => c,
            _ => return,
        };

        let tool_defs = self.app.state::<tools::ToolRegistry>().definitions();

        let _ = provider_tx.send(ProviderRequest::Stream {
            blocks,
            model: conv.model.external_id,
            tools: tool_defs,
        });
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

        let (provider_tx, provider_rx) = module.bind(self.id, config);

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

/// Turn scheduler — watches for unanswered blocks and signals the actor.
/// Only fires when the conversation is not latched. The actor checks its
/// own `streaming` flag to prevent duplicate requests.
async fn run_scheduler(
    conv_id: i64,
    app: tauri::AppHandle,
    read_latched: ReadSignal<bool>,
    blocks_ready: Arc<tokio::sync::Notify>,
) {
    let store = app.state::<Store>();
    let db_changes = store.changes.clone();

    reactive! {
        let latched = read_latched.get();
        db_changes.react();

        tracing::debug!(conversation_id = conv_id, latched, "scheduler tick");

        if !latched {
            let unanswered = store
                .get_unanswered_blocks(conv_id)
                .await
                .unwrap_or_default();

            if !unanswered.is_empty() {
                tracing::info!(conversation_id = conv_id, count = unanswered.len(), "scheduler: blocks ready");
                blocks_ready.notify_one();
            }
        }
    }
}

/// State broadcaster — emits `ConversationState` to the frontend whenever
/// the conversation's latched/streaming state or block inventory changes.
/// Purely reactive: reads the same signals as the scheduler, derives state,
/// pushes it out. No imperative send() calls anywhere else.
async fn run_state_broadcaster(
    conv_id: i64,
    app: tauri::AppHandle,
    read_latched: ReadSignal<bool>,
) {
    let store = app.state::<Store>();
    let bus = app.state::<std::sync::Arc<EventBus>>();
    let db_changes = store.changes.clone();

    reactive! {
        let latched = read_latched.get();
        db_changes.react();

        let work_due = !store
            .get_unanswered_blocks(conv_id)
            .await
            .unwrap_or_default()
            .is_empty();

        bus.send(BusEvent::ConversationState {
            conversation_id: conv_id,
            latched,
            work_due,
        });
    }
}

impl PerConversationActor for ConversationActor {
    fn spawn(id: i64, app: tauri::AppHandle) -> tokio::sync::mpsc::UnboundedSender<BusEvent> {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let (read_latched, write_latched) = create_signal(true);

        let blocks_ready = Arc::new(tokio::sync::Notify::new());

        let scheduler = tokio::spawn(run_scheduler(
            id,
            app.clone(),
            read_latched.clone(),
            blocks_ready.clone(),
        ));
        let tool_handles = tools::spawn_pipeline(id, app.clone(), read_latched.clone());
        let state_broadcaster = tokio::spawn(run_state_broadcaster(
            id,
            app.clone(),
            read_latched.clone(),
        ));

        let actor = ConversationActor {
            id,
            app,
            mailbox: rx,
            write_latched,
            read_latched,
            blocks_ready,
            provider_tx: None,
            streaming: false,
        };
        tokio::spawn(async move {
            actor.run().await;
            scheduler.abort();
            state_broadcaster.abort();
            for h in &tool_handles {
                h.abort();
            }
        });

        tx
    }

    handles![
        DraftPromoted, BlocksAppended, ToolCallReceived,
        InterruptRequested, UnlatchRequested, UnlatchAll,
        StreamDone, StreamError, StreamClosed,
    ];
}

// ─── TitleActor ──────────────────────────────────────────────────────────────

/// Per-conversation actor that handles automatic title generation.
///
/// Reacts to:
/// - `BlocksAppended` — sets a volatile title from the first block's text
/// - `StreamDone { EndTurn }` — derives an LLM-generated title if still volatile
struct TitleActor {
    id: i64,
    app: tauri::AppHandle,
    mailbox: tokio::sync::mpsc::UnboundedReceiver<BusEvent>,
}

/// Maximum number of blocks before we stop attempting LLM title derivation.
const TITLE_DERIVE_MAX_BLOCKS: usize = 8;

impl TitleActor {
    async fn run(mut self) {
        while let Some(event) = self.mailbox.recv().await {
            self.handle(event).await;
        }
    }

    async fn handle(&self, event: BusEvent) {
        match event {
            BusEvent::BlocksAppended { .. } | BusEvent::DraftPromoted { .. } => {
                self.volatile_title().await;
            }
            BusEvent::StreamDone {
                stop_reason: Some(StopReason::EndTurn),
                ..
            } => {
                self.derive_title().await;
            }
            _ => {}
        }
    }

    /// Set a volatile title from the first block's text content.
    async fn volatile_title(&self) {
        let store = self.app.state::<Store>();
        let bus = self.app.state::<std::sync::Arc<EventBus>>();

        if store.block_count(self.id).await.unwrap_or(1) != 1 {
            return;
        }
        let blocks = match store.list_blocks(self.id).await {
            Ok(b) if !b.is_empty() => b,
            _ => return,
        };
        let text = chat::text_content(&blocks);
        if text.trim().is_empty() {
            return;
        }
        let title: String = text.chars().take(60).collect();
        let trimmed = title.trim().to_owned();
        let _ = store.update_conversation_title(self.id, trimmed.clone(), true).await;
        bus.send(BusEvent::TitleUpdated {
            conversation_id: self.id,
            title: trimmed,
        });
    }

    /// Derive a title using the cheapest available model.
    async fn derive_title(&self) {
        let store = self.app.state::<Store>();
        let deferred_registry = self.app.state::<crate::deferred::Deferred<ProviderRegistry>>();
        let registry = deferred_registry.get().await;
        let bus = self.app.state::<std::sync::Arc<EventBus>>();

        let conv = match store.find_conversation(self.id).await {
            Ok(Some(c)) if c.title_volatile => c,
            _ => return,
        };

        let blocks = match store.list_blocks(self.id).await {
            Ok(b) if !b.is_empty() && b.len() <= TITLE_DERIVE_MAX_BLOCKS => b,
            _ => return,
        };

        let instance = match store.find_provider_instance(conv.model.provider_id.clone()).await {
            Ok(Some(i)) => i,
            _ => return,
        };

        let module = match registry.get(&instance.provider_type) {
            Some(m) => m,
            None => return,
        };

        let title_model = match module.cheapest_model() {
            Some(m) => m.to_owned(),
            None => return,
        };

        let config =
            match module.get_config(conv.model.provider_id.clone()).await {
                Ok(Some(mut c)) => {
                    let work_dir = std::env::temp_dir()
                        .join("ronna-lightspeed")
                        .join("title-gen");
                    let _ = std::fs::create_dir_all(&work_dir);
                    c["work_dir"] =
                        serde_json::Value::String(work_dir.to_string_lossy().into_owned());
                    c
                }
                Ok(None) | Err(_) => return,
            };

        let mut summary = String::new();
        for block in &blocks {
            match block.block_type.as_str() {
                "text" | "thinking" => {}
                _ => continue,
            }
            let content = block.fields.get("content")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if content.is_empty() {
                continue;
            }
            let Some(role) = block.role else { continue };
            let truncated: String = content.chars().take(500).collect();
            summary.push_str(role.as_str());
            summary.push_str(": ");
            summary.push_str(&truncated);
            summary.push_str("\n\n");
        }

        let title_blocks = vec![chat::Block {
            id: 0,
            role: Some(chat::Role::User),
            block_type: "text".into(),
            created_at: String::new(),
            fields: {
                let mut m = serde_json::Map::new();
                m.insert("content".into(), serde_json::Value::String(format!(
                    "Generate a concise title (3-7 words) for this conversation. \
                     Return ONLY the title text, no quotes, no explanation.\n\n{summary}"
                )));
                m
            },
        }];

        let stream_output = match module
            .stream(llm::StreamContext {
                config,
                conversation_id: 0,
                blocks: title_blocks,
                model: title_model,
                tools: vec![],
            })
            .await
        {
            Ok(o) => o,
            Err(e) => {
                tracing::warn!(conversation_id = self.id, error = %e, "title derivation failed");
                return;
            }
        };

        let mut title = String::new();
        let mut events = stream_output.events;
        while let Some(event) = events.next().await {
            if let Ok(llm::types::StreamEvent::TextDelta { text }) = event {
                title.push_str(&text);
            }
        }

        let title = title.trim().trim_matches('"').trim();
        if title.is_empty() {
            return;
        }

        // Check volatile flag again — user may have set a title while streaming
        if let Ok(Some(c)) = store.find_conversation(self.id).await {
            if !c.title_volatile {
                return;
            }
        }

        let _ = store.update_conversation_title(self.id, title.to_owned(), false).await;
        bus.send(BusEvent::TitleUpdated {
            conversation_id: self.id,
            title: title.to_owned(),
        });
        tracing::info!(conversation_id = self.id, title, "title derived");
    }
}

impl PerConversationActor for TitleActor {
    fn spawn(id: i64, app: tauri::AppHandle) -> tokio::sync::mpsc::UnboundedSender<BusEvent> {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(TitleActor { id, app, mailbox: rx }.run());
        tx
    }

    handles![BlocksAppended, DraftPromoted, StreamDone];
}

// ─── Actor registration + Reactor ────────────────────────────────────────────

register_actors![ConversationActor, TitleActor];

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
    spawn_settings_reactor(watcher_app);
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
    let db_changes = store.changes.clone();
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

                if let Ok(Some(conversation_id)) = store.conversation_for_block(block_id).await {
                    bus.send(BusEvent::BlocksChanged {
                        conversation_id,
                        block_id,
                    });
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

/// IPC: retry a failed tool call by creating a new tool_call block.
///
/// Inserts a new tool_call block with the same name/input but new tool_call_id,
/// then unlatches the conversation so the scheduler picks it up.
#[tauri::command]
pub(crate) async fn retry_tool_call(
    conversation_id: i64,
    _old_tool_call_id: String,
    name: String,
    input: String,
    store: tauri::State<'_, Store>,
    bus: tauri::State<'_, std::sync::Arc<EventBus>>,
) -> Result<(), String> {
    let tool_call_id = uuid::Uuid::new_v4().to_string();
    
    store
        .insert_tool_call_block(conversation_id, Role::Assistant, tool_call_id, name, input)
        .await
        .map_err(|e| e.to_string())?;

    bus.send(BusEvent::UnlatchRequested { conversation_id });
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
