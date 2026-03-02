use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use tokio::task::AbortHandle;

use futures::StreamExt;
use tauri::Manager;

use crate::chat::{
    self, BlockContent, BusEvent, InputBlock, Role, StreamUsage, TurnOutcome,
};
use crate::llm::{self, ProviderRegistry};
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
struct ConversationActor {
    id: i64,
    app: tauri::AppHandle,
    mailbox: tokio::sync::mpsc::UnboundedReceiver<BusEvent>,
    write_latched: WriteSignal<bool>,
    abort_handle: Arc<Mutex<Option<AbortHandle>>>,
}

impl ConversationActor {
    async fn run(mut self) {
        tracing::info!(conversation_id = self.id, "conversation actor started");
        while let Some(event) = self.mailbox.recv().await {
            self.handle(event);
        }
        tracing::info!(conversation_id = self.id, "conversation actor stopped");
    }

    fn handle(&mut self, event: BusEvent) {
        let label: &'static str = (&event).into();
        tracing::debug!(conversation_id = self.id, event = label, "actor handle");
        match event {
            BusEvent::DraftPromoted { .. } => self.handle_draft_promoted(),
            BusEvent::BlocksAppended { blocks, .. } => self.handle_blocks_appended(blocks),
            BusEvent::ToolCallReceived { tool_call_id, name, input, .. } => {
                self.handle_tool_call_received(&tool_call_id, &name, &input);
            }
            BusEvent::InterruptRequested { .. } => self.handle_interrupt(),
            BusEvent::UnlatchRequested { .. } | BusEvent::UnlatchAll { .. } => {
                self.handle_unlatch();
            }
            _ => {}
        }
    }

    // ── Event handlers ──────────────────────────────────────────────────
    // Each handler mutates data (store + signals). The reactive scheduler
    // detects the change and acts — no imperative start_turn() calls.

    fn handle_draft_promoted(&mut self) {
        let store = self.app.state::<Store>();
        let bus = self.app.state::<std::sync::Arc<EventBus>>();

        match store.promote_draft(self.id) {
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

    fn handle_blocks_appended(&mut self, blocks: Vec<InputBlock>) {
        tracing::info!(conversation_id = self.id, block_count = blocks.len(), "appending user blocks");
        let store = self.app.state::<Store>();
        let bus = self.app.state::<std::sync::Arc<EventBus>>();

        match store.insert_user_blocks(self.id, &blocks) {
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

    fn handle_tool_call_received(&self, _provider_tool_call_id: &str, name: &str, input: &str) {
        let store = self.app.state::<Store>();
        let tool_call_id = uuid::Uuid::new_v4().to_string();

        let _ = store.insert_tool_call_block(self.id, Role::Assistant, &tool_call_id, name, input);

        match store.enqueue_tool_call(self.id, &tool_call_id, name, input) {
            Ok(id) => tracing::info!(conversation_id = self.id, pending_id = id, name, "tool call enqueued"),
            Err(e) => tracing::error!(conversation_id = self.id, error = %e, "failed to enqueue tool call"),
        }
    }

    fn handle_interrupt(&self) {
        if let Some(handle) = self.abort_handle.lock().unwrap().take() {
            handle.abort();
            tracing::info!(conversation_id = self.id, "turn interrupted");
        }
    }

    fn handle_unlatch(&mut self) {
        self.write_latched.set(false);
        tracing::info!(conversation_id = self.id, "unlatched");
    }
}

// ─── Reactive scheduler ─────────────────────────────────────────────────────

/// Turn scheduler — watches for pending user blocks and starts turns.
/// Only fires when the conversation is not latched and no turn is active.
async fn run_scheduler(
    conv_id: i64,
    app: tauri::AppHandle,
    read_latched: ReadSignal<bool>,
    abort_handle: Arc<Mutex<Option<AbortHandle>>>,
) {
    let store = app.state::<Store>();
    let db_changes = store.changes.clone();
    let (read_active, write_active) = create_signal(false);

    reactive! {
        let latched = read_latched.get();
        let active = read_active.get();
        db_changes.react();

        tracing::trace!(conversation_id = conv_id, latched, active, "scheduler tick");
        if !latched && !active {
            schedule_turn(conv_id, &app, &abort_handle, &write_active);
        }
    }
}

/// If there are pending user blocks, spawn a turn and a completion watcher.
fn schedule_turn(
    conv_id: i64,
    app: &tauri::AppHandle,
    abort_handle: &Arc<Mutex<Option<AbortHandle>>>,
    write_active: &WriteSignal<bool>,
) {
    let store = app.state::<Store>();

    let has_work = store
        .has_pending_user_blocks(conv_id)
        .unwrap_or(false);
    if !has_work {
        tracing::trace!(conversation_id = conv_id, "schedule_turn: no pending user blocks");
        return;
    }

    tracing::info!(conversation_id = conv_id, "schedule_turn: starting turn");
    write_active.set(true);

    let app = app.clone();
    let join = tokio::spawn({
        let app = app.clone();
        async move { run_chat_stream_inner(&app, conv_id).await }
    });
    *abort_handle.lock().unwrap() = Some(join.abort_handle());

    let write_active = write_active.clone();
    let abort_clone = abort_handle.clone();
    tokio::spawn(async move {
        let bus = app.state::<std::sync::Arc<EventBus>>();
        let outcome = match join.await {
            Ok(Ok(stop_reason)) => match stop_reason {
                Some(llm::types::StopReason::EndTurn) | None => TurnOutcome::Complete,
                Some(llm::types::StopReason::MaxTokens) => {
                    bus.send(BusEvent::StreamError {
                        conversation_id: conv_id,
                        error: "Context window limit reached".into(),
                    });
                    TurnOutcome::MaxTokens
                }
                Some(llm::types::StopReason::ToolUse) => TurnOutcome::ToolUse,
            },
            Ok(Err(e)) => {
                tracing::error!(conversation_id = conv_id, error = %e, "turn failed");
                bus.send(BusEvent::StreamError {
                    conversation_id: conv_id,
                    error: e.clone(),
                });
                TurnOutcome::Error(e)
            }
            Err(e) if e.is_cancelled() => {
                bus.send(BusEvent::StreamDone {
                    conversation_id: conv_id,
                    usage: None,
                });
                TurnOutcome::Interrupted
            }
            Err(e) => {
                let msg = e.to_string();
                tracing::error!(conversation_id = conv_id, error = %msg, "turn panicked");
                TurnOutcome::Error(msg)
            }
        };

        *abort_clone.lock().unwrap() = None;
        bus.send(BusEvent::TurnFinished {
            conversation_id: conv_id,
            outcome,
        });
        write_active.set(false);

        tracing::info!(conversation_id = conv_id, "turn finished");
    });
}

impl PerConversationActor for ConversationActor {
    fn spawn(id: i64, app: tauri::AppHandle) -> tokio::sync::mpsc::UnboundedSender<BusEvent> {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let (read_latched, write_latched) = create_signal(true);
        let abort_handle: Arc<Mutex<Option<AbortHandle>>> = Arc::new(Mutex::new(None));

        let scheduler = tokio::spawn(run_scheduler(
            id,
            app.clone(),
            read_latched,
            abort_handle.clone(),
        ));
        let tool_handles = tools::spawn_pipeline(id, app.clone());

        let actor = ConversationActor {
            id,
            app,
            mailbox: rx,
            write_latched,
            abort_handle,
        };
        tokio::spawn(async move {
            actor.run().await;
            scheduler.abort();
            for h in &tool_handles {
                h.abort();
            }
        });

        tx
    }

    handles![
        DraftPromoted, BlocksAppended, ToolCallReceived,
        InterruptRequested, UnlatchRequested, UnlatchAll,
    ];
}

// ─── TitleActor ──────────────────────────────────────────────────────────────

/// Per-conversation actor that handles automatic title generation.
///
/// Reacts to:
/// - `BlocksAppended` — sets a volatile title from the first block's text
/// - `TurnFinished { Complete }` — derives an LLM-generated title if still volatile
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
                self.volatile_title();
            }
            BusEvent::TurnFinished {
                outcome: TurnOutcome::Complete,
                ..
            } => {
                self.derive_title().await;
            }
            _ => {}
        }
    }

    /// Set a volatile title from the first block's text content.
    fn volatile_title(&self) {
        let store = self.app.state::<Store>();
        let bus = self.app.state::<std::sync::Arc<EventBus>>();

        if store.block_count(self.id).unwrap_or(1) != 1 {
            return;
        }
        let blocks = match store.list_blocks(self.id) {
            Ok(b) if !b.is_empty() => b,
            _ => return,
        };
        let text = chat::text_content(&blocks);
        if text.trim().is_empty() {
            return;
        }
        let title: String = text.chars().take(60).collect();
        let trimmed = title.trim();
        let _ = store.update_conversation_title(self.id, trimmed, true);
        bus.send(BusEvent::TitleUpdated {
            conversation_id: self.id,
            title: trimmed.to_owned(),
        });
    }

    /// Derive a title using the cheapest available model.
    async fn derive_title(&self) {
        let store = self.app.state::<Store>();
        let registry = self.app.state::<ProviderRegistry>();
        let bus = self.app.state::<std::sync::Arc<EventBus>>();

        let conv = match store.find_conversation(self.id) {
            Ok(Some(c)) if c.title_volatile => c,
            _ => return,
        };

        let blocks = match store.list_blocks(self.id) {
            Ok(b) if !b.is_empty() && b.len() <= TITLE_DERIVE_MAX_BLOCKS => b,
            _ => return,
        };

        let instance = match store.find_provider_instance(&conv.model.provider_id) {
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
            match store.with_conn(|conn| module.get_config(conn, &conv.model.provider_id)) {
                Ok(mut c) => {
                    let work_dir = std::env::temp_dir()
                        .join("ronna-lightspeed")
                        .join("title-gen");
                    let _ = std::fs::create_dir_all(&work_dir);
                    c["work_dir"] =
                        serde_json::Value::String(work_dir.to_string_lossy().into_owned());
                    c
                }
                Err(_) => return,
            };

        let mut summary = String::new();
        for block in &blocks {
            let content = match &block.content {
                BlockContent::Text { content } => content.as_str(),
                BlockContent::Thinking { content, .. } => content.as_str(),
                _ => continue,
            };
            if content.is_empty() {
                continue;
            }
            let truncated: String = content.chars().take(500).collect();
            summary.push_str(block.role.as_str());
            summary.push_str(": ");
            summary.push_str(&truncated);
            summary.push_str("\n\n");
        }

        let title_blocks = vec![chat::Block {
            id: 0,
            role: chat::Role::User,
            created_at: String::new(),
            content: chat::BlockContent::Text {
                content: format!(
                    "Generate a concise title (3-7 words) for this conversation. \
                     Return ONLY the title text, no quotes, no explanation.\n\n{summary}"
                ),
            },
        }];

        let stream_output = match module
            .stream(llm::StreamContext {
                config,
                conversation_id: 0,
                blocks: title_blocks,
                model: title_model,
                session_id: None,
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
        if let Ok(Some(c)) = store.find_conversation(self.id) {
            if !c.title_volatile {
                return;
            }
        }

        let _ = store.update_conversation_title(self.id, title, false);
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

    handles![BlocksAppended, DraftPromoted, TurnFinished];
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

    spawn_block_watcher(watcher_app);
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
                    match store.with_conn(|conn| {
                        use rusqlite::OptionalExtension;
                        conn.query_row(
                            "SELECT block_id FROM conversation_blocks WHERE id = ?1",
                            [change.rowid],
                            |row| row.get::<_, i64>(0),
                        ).optional().map_err(Into::into)
                    }) {
                        Ok(Some(id)) => id,
                        _ => continue,
                    }
                } else if change.table == "blocks" {
                    change.rowid
                } else {
                    // Content tables: block_id is the PK (= rowid)
                    change.rowid
                };

                if let Ok(Some(conversation_id)) = store.conversation_for_block(block_id) {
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

/// The turn loop. Reads conversation blocks, builds LLM messages, streams
/// the response, and persists blocks as they arrive.
async fn run_chat_stream_inner(
    app: &tauri::AppHandle,
    conversation_id: i64,
) -> Result<Option<llm::types::StopReason>, String> {
    let store = app.state::<Store>();
    let registry = app.state::<ProviderRegistry>();
    let bus = app.state::<std::sync::Arc<EventBus>>();

    tracing::debug!(conversation_id, "stream: finding conversation");
    let conv = store
        .find_conversation(conversation_id)
        .map_err(|e| e.to_string())?
        .ok_or("conversation not found")?;

    tracing::debug!(conversation_id, provider_id = %conv.model.provider_id, "stream: finding provider instance");
    let instance = store
        .find_provider_instance(&conv.model.provider_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("provider {} not found", conv.model.provider_id))?;

    tracing::debug!(conversation_id, provider_type = %instance.provider_type, "stream: resolving module");
    let module = registry
        .get(&instance.provider_type)
        .ok_or_else(|| format!("unknown provider type: {}", instance.provider_type))?;

    tracing::debug!(conversation_id, "stream: loading config");
    let mut config = store.with_conn(|conn| module.get_config(conn, &conv.model.provider_id))
        .map_err(|e| e.to_string())?;

    // Inject a temp workspace dir for providers that spawn subprocesses
    let work_dir = std::env::temp_dir()
        .join("ronna-lightspeed")
        .join("providers")
        .join(&instance.name)
        .join(&instance.id)
        .join("workspace");
    std::fs::create_dir_all(&work_dir).map_err(|e| e.to_string())?;
    config["work_dir"] = serde_json::Value::String(work_dir.to_string_lossy().into_owned());
    let session_id = store
        .get_claude_code_session(conversation_id)
        .map_err(|e| e.to_string())?;

    // --- Read blocks ---
    let blocks = store
        .list_blocks(conversation_id)
        .map_err(|e| e.to_string())?;

    if blocks.is_empty() {
        return Err("no blocks in conversation".into());
    }

    tracing::debug!(conversation_id, block_count = blocks.len(), "stream: transmitting to provider");

    bus.send(BusEvent::StreamStatus {
        conversation_id,
        label: "Sending…".into(),
        subtitle: None,
    });

    // --- Transmit to provider ---
    let stream_output = module
        .stream(llm::StreamContext {
            config,
            conversation_id,
            blocks,
            model: conv.model.external_id,
            session_id,
            tools: app.state::<tools::ToolRegistry>().definitions(),
        })
        .await
        .map_err(|e| e.to_string())?;

    if let Some(ref sid) = stream_output.session_id {
        let _ = store.save_claude_code_session(
            conversation_id,
            &conv.model.provider_id,
            sid,
        );
    }

    // --- Consume stream events ---
    let mut events = stream_output.events;
    let mut final_stop_reason: Option<llm::types::StopReason> = None;

    // No block-tracking state — each event resolves its target block via
    // timestamp-ordered DB lookup (most recent block of matching type).
    let mut content_final_received = false;

    // Tool use tracking — accumulates the input JSON across deltas.
    // On ToolUseEnd the block is finalized and a pending_tool_calls row is enqueued.
    let mut current_tool_call: Option<(i64, String, String, String)> = None; // (block_id, tool_call_id, name, input_json)

    while let Some(event) = events.next().await {
        let now = crate::store::now_iso8601();

        match event {
            Ok(llm::types::StreamEvent::ProviderStatus { label }) => {
                bus.send(BusEvent::StreamStatus {
                    conversation_id,
                    label: "Sending…".into(),
                    subtitle: Some(label),
                });
            }

            Ok(llm::types::StreamEvent::Connected) => {
                tracing::debug!(conversation_id, "stream: connected");
                bus.send(BusEvent::StreamStatus {
                    conversation_id,
                    label: "Waiting for response…".into(),
                    subtitle: None,
                });
            }

            // --- Text blocks ---

            Ok(llm::types::StreamEvent::TextBlockStart) => {
                store
                    .insert_text_block(conversation_id, Role::Assistant, "")
                    .map_err(|e| e.to_string())?;

                // Clear status label — content is flowing
                bus.send(BusEvent::StreamStatus {
                    conversation_id,
                    label: String::new(),
                    subtitle: None,
                });
            }

            Ok(llm::types::StreamEvent::TextDelta { text }) => {
                let found = store
                    .append_to_latest_block(conversation_id, Role::Assistant, "text", &text, &now)
                    .map_err(|e| e.to_string())?;

                // Lazy block creation for providers that don't emit TextBlockStart
                if !found {
                    store
                        .insert_text_block(conversation_id, Role::Assistant, "")
                        .map_err(|e| e.to_string())?;
                    store
                        .append_to_latest_block(conversation_id, Role::Assistant, "text", &text, &now)
                        .map_err(|e| e.to_string())?;
                }
            }

            // --- Thinking blocks ---

            Ok(llm::types::StreamEvent::ThinkingStart) => {
                store
                    .insert_thinking_block(conversation_id, Role::Assistant)
                    .map_err(|e| e.to_string())?;

                // Clear status label — content is flowing
                bus.send(BusEvent::StreamStatus {
                    conversation_id,
                    label: String::new(),
                    subtitle: None,
                });
            }

            Ok(llm::types::StreamEvent::ThinkingDelta { text }) => {
                store
                    .append_to_latest_block(conversation_id, Role::Assistant, "thinking", &text, &now)
                    .map_err(|e| e.to_string())?;
            }

            Ok(llm::types::StreamEvent::ThinkingEnd) => {}

            // --- Data integrity final persist ---

            Ok(llm::types::StreamEvent::ContentFinal { blocks }) => {
                for block in &blocks {
                    let (block_type, text) = match block {
                        llm::types::FinalContentBlock::Thinking { text } => ("thinking", text.as_str()),
                        llm::types::FinalContentBlock::Text { text } => ("text", text.as_str()),
                    };
                    let _ = store.set_latest_block_text(
                        conversation_id, Role::Assistant, block_type, text, &now, Some(&now),
                    );
                }
                content_final_received = true;
                tracing::debug!(conversation_id, "stream: ContentFinal persisted");
            }

            Ok(llm::types::StreamEvent::TextFinal { text }) => {
                // Fallback for providers that emit TextFinal (result event).
                // Only persist if ContentFinal wasn't received (avoid double-write).
                if !content_final_received {
                    tracing::debug!(conversation_id, len = text.len(), "stream: TextFinal fallback persist");
                    let _ = store.set_latest_block_text(
                        conversation_id, Role::Assistant, "text", &text, &now, None,
                    );
                }
            }

            // --- Message lifecycle ---

            Ok(llm::types::StreamEvent::MessageEnd { usage, stop_reason }) => {
                bus.send(BusEvent::StreamDone {
                    conversation_id,
                    usage: Some(StreamUsage {
                        input_tokens: usage.input_tokens,
                        output_tokens: usage.output_tokens,
                    }),
                });

                final_stop_reason = Some(stop_reason);
            }

            Err(e) => {
                tracing::warn!(conversation_id, error = %e, "stream error");
                bus.send(BusEvent::StreamError {
                    conversation_id,
                    error: e.to_string(),
                });
                return Err(e.to_string());
            }

            // --- Tool use blocks ---

            Ok(llm::types::StreamEvent::ToolUseStart { id, name }) => {
                let block_id = store
                    .insert_tool_call_block(conversation_id, Role::Assistant, &id, &name, "")
                    .map_err(|e| e.to_string())?;
                current_tool_call = Some((block_id, id, name, String::new()));
            }

            Ok(llm::types::StreamEvent::ToolUseInputDelta { json }) => {
                if let Some((_, _, _, ref mut input_buf)) = current_tool_call {
                    input_buf.push_str(&json);
                }
            }

            Ok(llm::types::StreamEvent::ToolUseEnd) => {
                if let Some((block_id, tool_call_id, name, input_json)) = current_tool_call.take() {
                    let _ = store.update_tool_call_block_input(block_id, &input_json);

                    // Enqueue directly — no bus event needed for streaming tool calls
                    match store.enqueue_tool_call(conversation_id, &tool_call_id, &name, &input_json) {
                        Ok(id) => tracing::info!(conversation_id, pending_id = id, name = %name, "tool call enqueued from stream"),
                        Err(e) => tracing::error!(conversation_id, error = %e, "failed to enqueue tool call from stream"),
                    }
                }
            }

        }
    }

    // Stream ended without MessageEnd — emit StreamDone anyway
    if final_stop_reason.is_none() {
        tracing::warn!(conversation_id, "stream ended without MessageEnd");
        bus.send(BusEvent::StreamDone {
            conversation_id,
            usage: None,
        });
    }

    tracing::info!(conversation_id, "stream complete");
    Ok(final_stop_reason)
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
