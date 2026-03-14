use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use tokio::task::AbortHandle;

use futures::StreamExt;
use tauri::Manager;

use crate::chat::{
    self, BusEvent, InputBlock, Role, StreamUsage, TurnOutcome,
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
    active_tasks: Arc<Mutex<HashMap<i64, AbortHandle>>>,
}

impl ConversationActor {
    async fn run(mut self) {
        tracing::info!(conversation_id = self.id, "conversation actor started");
        while let Some(event) = self.mailbox.recv().await {
            self.handle(event).await;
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

    fn handle_interrupt(&self) {
        let mut tasks = self.active_tasks.lock().unwrap();
        if !tasks.is_empty() {
            for handle in tasks.values() {
                handle.abort();
            }
            tasks.clear();
            self.write_latched.set(true);
            tracing::info!(conversation_id = self.id, "turn interrupted, latched");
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
    active_tasks: Arc<Mutex<HashMap<i64, AbortHandle>>>,
) {
    let store = app.state::<Store>();
    let db_changes = store.changes.clone();

    reactive! {
        let latched = read_latched.get();
        db_changes.react();

        tracing::debug!(conversation_id = conv_id, latched, "scheduler tick");
        if !latched {
            schedule_turns(conv_id, &app, &active_tasks).await;
        }
    }
}

/// If there are unanswered blocks, spawn a turn and a completion watcher for each.
async fn schedule_turns(
    conv_id: i64,
    app: &tauri::AppHandle,
    active_tasks: &Arc<Mutex<HashMap<i64, AbortHandle>>>,
) {
    let store = app.state::<Store>();

    let unanswered_blocks = store
        .get_unanswered_blocks(conv_id)
        .await
        .unwrap_or_default();

    if unanswered_blocks.is_empty() {
        tracing::debug!(conversation_id = conv_id, "schedule_turns: no unanswered blocks");
        return;
    }

    let mut tasks = active_tasks.lock().unwrap();

    for trigger_block_id in unanswered_blocks {
        if tasks.contains_key(&trigger_block_id) {
            continue;
        }

        tracing::info!(conversation_id = conv_id, trigger_block_id, "schedule_turns: starting turn");

        let app_clone = app.clone();
        let join = tokio::spawn({
            let app = app.clone();
            async move { run_chat_stream_inner(&app, conv_id).await }
        });
        
        tasks.insert(trigger_block_id, join.abort_handle());

        let tasks_clone = active_tasks.clone();
        tokio::spawn(async move {
            let bus = app_clone.state::<std::sync::Arc<EventBus>>();
            let store = app_clone.state::<Store>();
            let outcome = match join.await {
                Ok(Ok(stop_reason)) => match stop_reason {
                    Some(llm::types::StopReason::EndTurn) | None => TurnOutcome::Complete,
                    Some(llm::types::StopReason::MaxTokens) => {
                        let _ = store.insert_status_block(
                            conv_id, Role::Assistant, "error".into(), Some("Context window limit reached".into())
                        ).await;
                        bus.send(BusEvent::StreamError {
                            conversation_id: conv_id,
                            error: "Context window limit reached".into(),
                        });
                        TurnOutcome::MaxTokens
                    }
                    Some(llm::types::StopReason::ToolUse) => TurnOutcome::ToolUse,
                },
                Ok(Err(e)) => {
                    tracing::error!(conversation_id = conv_id, trigger_block_id, error = %e, "turn failed");
                    let _ = store.insert_status_block(
                        conv_id, Role::Assistant, "error".into(), Some(e.clone())
                    ).await;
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
                    tracing::error!(conversation_id = conv_id, trigger_block_id, error = %msg, "turn panicked");
                    let _ = store.insert_status_block(
                        conv_id, Role::Assistant, "error".into(), Some(msg.clone())
                    ).await;
                    TurnOutcome::Error(msg)
                }
            };

            tasks_clone.lock().unwrap().remove(&trigger_block_id);
            bus.send(BusEvent::TurnFinished {
                conversation_id: conv_id,
                outcome,
            });

            tracing::info!(conversation_id = conv_id, trigger_block_id, "turn finished");
        });
    }
}

impl PerConversationActor for ConversationActor {
    fn spawn(id: i64, app: tauri::AppHandle) -> tokio::sync::mpsc::UnboundedSender<BusEvent> {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let (read_latched, write_latched) = create_signal(true);
        let active_tasks: Arc<Mutex<HashMap<i64, AbortHandle>>> = Arc::new(Mutex::new(HashMap::new()));

        let scheduler = tokio::spawn(run_scheduler(
            id,
            app.clone(),
            read_latched,
            active_tasks.clone(),
        ));
        let tool_handles = tools::spawn_pipeline(id, app.clone());

        let actor = ConversationActor {
            id,
            app,
            mailbox: rx,
            write_latched,
            active_tasks,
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
                self.volatile_title().await;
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
            let truncated: String = content.chars().take(500).collect();
            summary.push_str(block.role.as_str());
            summary.push_str(": ");
            summary.push_str(&truncated);
            summary.push_str("\n\n");
        }

        let title_blocks = vec![chat::Block {
            id: 0,
            role: chat::Role::User,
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

/// The turn loop. Reads conversation blocks, builds LLM messages, streams
/// the response, and persists blocks as they arrive.
async fn run_chat_stream_inner(
    app: &tauri::AppHandle,
    conversation_id: i64,
) -> Result<Option<llm::types::StopReason>, String> {
    let store = app.state::<Store>();
    let deferred_registry = app.state::<crate::deferred::Deferred<ProviderRegistry>>();
    let registry = deferred_registry.get().await;
    let bus = app.state::<std::sync::Arc<EventBus>>();

    tracing::debug!(conversation_id, "stream: finding conversation");
    let conv = store
        .find_conversation(conversation_id)
        .await
        .map_err(|e| e.to_string())?
        .ok_or("conversation not found")?;

    tracing::debug!(conversation_id, provider_id = %conv.model.provider_id, "stream: finding provider instance");
    let instance = store
        .find_provider_instance(conv.model.provider_id.clone())
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("provider {} not found", conv.model.provider_id))?;

    tracing::debug!(conversation_id, provider_type = %instance.provider_type, "stream: resolving module");
    let module = registry
        .get(&instance.provider_type)
        .ok_or_else(|| format!("unknown provider type: {}", instance.provider_type))?;

    tracing::debug!(conversation_id, "stream: loading config");
    let mut config = module.get_config(conv.model.provider_id.clone()).await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("provider {} config not found", conv.model.provider_id))?;

    // Inject a temp workspace dir for providers that spawn subprocesses
    let work_dir = std::env::temp_dir()
        .join("ronna-lightspeed")
        .join("providers")
        .join(&instance.name)
        .join(&instance.id)
        .join("workspace");
    std::fs::create_dir_all(&work_dir).map_err(|e| e.to_string())?;
    config["work_dir"] = serde_json::Value::String(work_dir.to_string_lossy().into_owned());

    // --- Read blocks ---
    let blocks = store
        .list_blocks(conversation_id)
        .await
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
            tools: app.state::<tools::ToolRegistry>().definitions(),
        })
        .await
        .map_err(|e| e.to_string())?;

    // --- Consume stream events ---
    let mut events = stream_output.events;
    let mut final_stop_reason: Option<llm::types::StopReason> = None;

    // Block ID tracking — ensures each stream only updates its own block.
    let mut current_streaming_block: Option<i64> = None;
    let mut current_thinking_block: Option<i64> = None;
    let mut content_final_received = false;

    // Tool use tracking — streaming_tool_call block ID and metadata.
    // Input is appended directly to DB, not tracked in memory.
    let mut current_streaming_tool_call: Option<(i64, String, String)> = None; // (block_id, tool_call_id, name)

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
                let block_id = store
                    .insert_streaming_block(conversation_id, Role::Assistant)
                    .await
                    .map_err(|e| e.to_string())?;
                current_streaming_block = Some(block_id);

                bus.send(BusEvent::StreamStatus {
                    conversation_id,
                    label: String::new(),
                    subtitle: None,
                });
            }

            Ok(llm::types::StreamEvent::TextDelta { text }) => {
                // Use tracked block ID if available, otherwise lazy-create
                if let Some(block_id) = current_streaming_block {
                    store
                        .append_to_block_by_id(block_id, "block_text", text, now)
                        .await
                        .map_err(|e| e.to_string())?;
                } else {
                    let block_id = store
                        .insert_streaming_block(conversation_id, Role::Assistant)
                        .await
                        .map_err(|e| e.to_string())?;
                    current_streaming_block = Some(block_id);
                    store
                        .append_to_block_by_id(block_id, "block_text", text.clone(), now)
                        .await
                        .map_err(|e| e.to_string())?;
                }
            }

            // --- Thinking blocks ---

            Ok(llm::types::StreamEvent::ThinkingStart) => {
                let block_id = store
                    .insert_streaming_thinking_block(conversation_id, Role::Assistant)
                    .await
                    .map_err(|e| e.to_string())?;
                current_thinking_block = Some(block_id);

                bus.send(BusEvent::StreamStatus {
                    conversation_id,
                    label: String::new(),
                    subtitle: None,
                });
            }

            Ok(llm::types::StreamEvent::ThinkingDelta { text }) => {
                // Use tracked block ID if available, otherwise lazy-create
                if let Some(block_id) = current_thinking_block {
                    store
                        .append_to_block_by_id(block_id, "block_thinking", text, now)
                        .await
                        .map_err(|e| e.to_string())?;
                } else {
                    let block_id = store
                        .insert_streaming_thinking_block(conversation_id, Role::Assistant)
                        .await
                        .map_err(|e| e.to_string())?;
                    current_thinking_block = Some(block_id);
                    store
                        .append_to_block_by_id(block_id, "block_thinking", text.clone(), now)
                        .await
                        .map_err(|e| e.to_string())?;
                }
            }

            Ok(llm::types::StreamEvent::ThinkingEnd) => {
                current_thinking_block = None;
            }

            // --- Data integrity final persist ---

            Ok(llm::types::StreamEvent::ContentFinal { blocks }) => {
                for block in &blocks {
                    match block {
                        llm::types::FinalContentBlock::Text { text } => {
                            store.insert_text_block(conversation_id, Role::Assistant, text.clone())
                                .await.map_err(|e| e.to_string())?;
                        }
                        llm::types::FinalContentBlock::Thinking { text } => {
                            // Create a new finalized thinking block — the
                            // streaming_thinking block is transient and will
                            // be hidden by the frontend once this exists.
                            let block_id = store.insert_thinking_block(conversation_id, Role::Assistant)
                                .await.map_err(|e| e.to_string())?;
                            store.append_to_block_by_id(
                                block_id, "block_thinking", text.clone(), now.clone(),
                            ).await.map_err(|e| e.to_string())?;
                        }
                    }
                }
                content_final_received = true;
                tracing::debug!(conversation_id, "stream: ContentFinal persisted");
            }

            Ok(llm::types::StreamEvent::TextFinal { text }) => {
                if !content_final_received {
                    tracing::debug!(conversation_id, len = text.len(), "stream: TextFinal fallback persist");
                    store.insert_text_block(conversation_id, Role::Assistant, text)
                        .await.map_err(|e| e.to_string())?;
                }
            }

            // --- Message lifecycle ---

            Ok(llm::types::StreamEvent::MessageEnd { usage, stop_reason }) => {
                // Fallback: if no text block was created, read streaming block content and create one
                if !content_final_received {
                    if let Some(block_id) = current_streaming_block {
                        match store.get_block_content(block_id, "block_text").await {
                            Ok(Some(content)) => {
                                tracing::debug!(conversation_id, len = content.len(), "stream: MessageEnd fallback persist from streaming block");
                                let _ = store.insert_text_block(conversation_id, Role::Assistant, content).await;
                            }
                            Ok(None) => {
                                tracing::warn!(conversation_id, "stream: streaming block has no content");
                            }
                            Err(e) => {
                                tracing::error!(conversation_id, error = %e, "stream: failed to read streaming block content");
                            }
                        }
                    }
                }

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
                    .insert_streaming_tool_call_block(conversation_id, Role::Assistant, id.clone(), name.clone())
                    .await
                    .map_err(|e| e.to_string())?;
                current_streaming_tool_call = Some((block_id, id, name));
            }

            Ok(llm::types::StreamEvent::ToolUseInputDelta { json }) => {
                if let Some((block_id, _, _)) = current_streaming_tool_call {
                    store
                        .append_to_streaming_tool_call(block_id, json, now)
                        .await
                        .map_err(|e| e.to_string())?;
                }
            }

            Ok(llm::types::StreamEvent::ToolUseEnd) => {
                if let Some((streaming_block_id, tool_call_id, name)) = current_streaming_tool_call.take() {
                    tracing::debug!(conversation_id, tool_call_id = %tool_call_id, name = %name, "stream: ToolUseEnd");
                    
                    // Read the accumulated input from the streaming block
                    let input = store
                        .get_streaming_tool_call_input(streaming_block_id)
                        .await
                        .map_err(|e| e.to_string())?
                        .unwrap_or_default();

                    if input.is_empty() {
                        tracing::warn!(conversation_id, tool_call_id = %tool_call_id, name = %name, "tool call with empty input - skipping");
                        continue;
                    }

                    // Insert the final tool_call block
                    let _ = store
                        .insert_tool_call_block(conversation_id, Role::Assistant, tool_call_id.clone(), name, input)
                        .await;
                    tracing::info!(conversation_id, tool_call_id = %tool_call_id, "tool call block inserted from stream");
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
