use std::collections::HashMap;
use std::sync::Mutex;

use tokio::task::AbortHandle;

use futures::StreamExt;
use tauri::Manager;

use crate::chat::{
    self, BusEvent, InputBlock, MessageStatus, StreamUsage, TurnOutcome,
};
use crate::llm::{self, ProviderRegistry};
use crate::store::Store;

/// Runtime actor for a single conversation.
///
/// Owns the per-conversation execution state: the active stream handle,
/// interrupt flag, and (future) the CER instance. The conversation is the
/// unit of work — the reactor dispatches events to it, and it manages its
/// own turn lifecycle.
pub(crate) struct Conversation {
    pub id: i64,
    abort_handle: Option<AbortHandle>,
    interrupted: bool,
    latched: bool,
}

impl Conversation {
    fn new(id: i64) -> Self {
        Self {
            id,
            abort_handle: None,
            interrupted: false,
            latched: true,
        }
    }

    pub(crate) fn register_stream(&mut self, handle: AbortHandle) {
        self.abort_handle = Some(handle);
    }

    pub(crate) fn clear_stream(&mut self) {
        self.abort_handle = None;
        self.interrupted = false;
    }

    pub(crate) fn abort(&mut self) -> bool {
        if let Some(handle) = self.abort_handle.take() {
            handle.abort();
            true
        } else {
            false
        }
    }

    pub(crate) fn mark_interrupted(&mut self) {
        self.interrupted = true;
    }

    pub(crate) fn was_interrupted(&self) -> bool {
        self.interrupted
    }

    pub(crate) fn is_active(&self) -> bool {
        self.abort_handle.is_some()
    }

    pub(crate) fn is_latched(&self) -> bool {
        self.latched
    }

    pub(crate) fn unlatch(&mut self) {
        self.latched = false;
    }
}

/// Registry of active conversation actors. Managed as Tauri state.
///
/// Conversations are created on-demand (get-or-create) and removed on teardown.
pub(crate) struct Conversations {
    map: Mutex<HashMap<i64, Conversation>>,
}

impl Conversations {
    pub(crate) fn new() -> Self {
        Self {
            map: Mutex::new(HashMap::new()),
        }
    }

    /// Access a conversation, creating it if it doesn't exist.
    pub(crate) fn with<F, R>(&self, id: i64, f: F) -> R
    where
        F: FnOnce(&mut Conversation) -> R,
    {
        let mut map = self.map.lock().unwrap();
        let conv = map.entry(id).or_insert_with(|| Conversation::new(id));
        f(conv)
    }

    pub(crate) fn remove(&self, id: i64) {
        self.map.lock().unwrap().remove(&id);
    }

    /// Unlatch all conversations. Returns the count of conversations that were latched.
    pub(crate) fn unlatch_all(&self) -> u64 {
        let mut map = self.map.lock().unwrap();
        let mut count = 0u64;
        for conv in map.values_mut() {
            if conv.latched {
                conv.unlatch();
                count += 1;
            }
        }
        count
    }
}

/// Global event bus — dual-fan-out to frontend (IPC) and backend (broadcast).
///
/// The frontend subscribes once at startup via `subscribe_event_bus`.
/// The Lattice reactor subscribes internally via `subscribe_internal`.
/// Any backend component can push typed events through `send`, which
/// fans out to both channels. Events are multiplexed by conversation ID.
pub(crate) struct EventBus {
    ipc: Mutex<Option<tauri::ipc::Channel<serde_json::Value>>>,
    broadcast: tokio::sync::broadcast::Sender<BusEvent>,
    seq: std::sync::atomic::AtomicU64,
}

impl EventBus {
    pub(crate) fn new() -> Self {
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

    /// Allocate a (seq, ts) pair without sending. Use this when the DB
    /// write must happen before the bus event but both need the same seq.
    pub(crate) fn next_seq(&self) -> (u64, u64) {
        let seq = self.seq.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos() as u64;
        (seq, ts)
    }

    /// Assign a monotonic sequence number and send the event.
    /// Fans out to frontend (IPC) and backend (broadcast). Returns the assigned seq.
    pub(crate) fn send(&self, event: BusEvent) -> u64 {
        let seq = self.seq.fetch_add(1, std::sync::atomic::Ordering::Relaxed);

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

/// The primary per-conversation actor. Owns the turn lifecycle: stream
/// handle, latch. Handles intent events from IPC and lifecycle events
/// from the reactive pipeline.
struct ConversationActor {
    id: i64,
    app: tauri::AppHandle,
    mailbox: tokio::sync::mpsc::UnboundedReceiver<BusEvent>,
    abort_handle: Option<AbortHandle>,
    latched: bool,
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
        match event {
            BusEvent::DraftPromoted { .. } => self.handle_draft_promoted(),
            BusEvent::MessageAppended { blocks, .. } => self.handle_message_appended(blocks),
            BusEvent::InterruptRequested { .. } => self.handle_interrupt(),
            BusEvent::UnlatchRequested { .. } | BusEvent::UnlatchAll { .. } => {
                self.handle_unlatch();
            }
            BusEvent::TurnFinished { outcome, .. } => self.handle_turn_finished(outcome),
            BusEvent::CodeExecRequested { exec_id, .. } => {
                self.handle_code_exec_requested(exec_id).await;
            }
            BusEvent::CodeExecCompleted { exec_id, .. } => {
                self.handle_code_exec_completed(exec_id).await;
            }
            _ => {}
        }
    }

    // ── Turn lifecycle ──────────────────────────────────────────────────

    /// Spawn the stream task and a completion watcher. The watcher awaits
    /// the stream's JoinHandle and maps its result to a TurnOutcome,
    /// emitting TurnFinished on the bus. If the task is aborted (interrupt),
    /// the watcher detects cancellation automatically.
    fn start_turn(&mut self) {
        if self.abort_handle.is_some() {
            tracing::warn!(conversation_id = self.id, "start_turn: turn already active");
            return;
        }

        let app = self.app.clone();
        let conv_id = self.id;
        let join = tokio::spawn(async move {
            run_chat_stream_inner(&app, conv_id).await
        });
        self.abort_handle = Some(join.abort_handle());

        let app = self.app.clone();
        tokio::spawn(async move {
            let bus = app.state::<EventBus>();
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
                Err(e) if e.is_cancelled() => TurnOutcome::Interrupted,
                Err(e) => {
                    let msg = e.to_string();
                    tracing::error!(conversation_id = conv_id, error = %msg, "turn panicked");
                    TurnOutcome::Error(msg)
                }
            };
            bus.send(BusEvent::TurnFinished {
                conversation_id: conv_id,
                outcome,
            });
        });
    }

    // ── Event handlers ──────────────────────────────────────────────────

    fn handle_draft_promoted(&mut self) {
        let store = self.app.state::<Store>();
        let bus = self.app.state::<EventBus>();

        let message_id = match store.promote_draft(self.id) {
            Ok(id) => id,
            Err(e) => {
                tracing::error!(conversation_id = self.id, error = %e, "draft promotion failed");
                bus.send(BusEvent::StreamError {
                    conversation_id: self.id,
                    error: e.to_string(),
                });
                return;
            }
        };

        bus.send(BusEvent::MessageCreated {
            conversation_id: self.id,
            message_id,
        });
        self.start_turn();
    }

    fn handle_message_appended(&mut self, blocks: Vec<InputBlock>) {
        let store = self.app.state::<Store>();
        let bus = self.app.state::<EventBus>();

        let message_id = match store.insert_user_message(self.id, &blocks) {
            Ok(id) => id,
            Err(e) => {
                tracing::error!(conversation_id = self.id, error = %e, "message insert failed");
                bus.send(BusEvent::StreamError {
                    conversation_id: self.id,
                    error: e.to_string(),
                });
                return;
            }
        };

        bus.send(BusEvent::MessageCreated {
            conversation_id: self.id,
            message_id,
        });
        self.start_turn();
    }

    fn handle_interrupt(&mut self) {
        if let Some(handle) = self.abort_handle.take() {
            handle.abort();
            tracing::info!(conversation_id = self.id, "turn interrupted");
        }
    }

    fn handle_unlatch(&mut self) {
        if self.latched {
            self.latched = false;
            tracing::info!(conversation_id = self.id, "unlatched");
        }
    }

    fn handle_turn_finished(&mut self, outcome: TurnOutcome) {
        self.abort_handle = None;

        if outcome == TurnOutcome::Interrupted {
            self.finalize_interrupted_message();
        }

        tracing::info!(conversation_id = self.id, ?outcome, "turn finished");
    }

    /// Clean up a partial assistant message left by an interrupted turn.
    /// Marks it complete and emits StreamDone so the frontend cleans up.
    fn finalize_interrupted_message(&self) {
        let store = self.app.state::<Store>();
        let bus = self.app.state::<EventBus>();

        let messages = match store.list_messages(self.id) {
            Ok(m) => m,
            Err(_) => return,
        };

        let last = match messages.last() {
            Some(m)
                if m.role == chat::MessageRole::Assistant
                    && m.status != chat::MessageStatus::Complete =>
            {
                m
            }
            _ => return,
        };

        let (seq, ts) = bus.next_seq();
        let _ = store.update_message_status(
            last.id,
            chat::MessageStatus::Complete,
            seq as i64,
            ts as i64,
        );
        bus.send(BusEvent::MessageStatus {
            conversation_id: self.id,
            message_id: last.id,
            status: chat::MessageStatus::Complete,
        });
        bus.send(BusEvent::StreamDone {
            conversation_id: self.id,
            message_id: last.id,
            usage: None,
        });
    }

    // ── Code execution stubs ────────────────────────────────────────────

    async fn handle_code_exec_requested(&mut self, exec_id: i64) {
        tracing::info!(conversation_id = self.id, exec_id, "code exec requested (stub)");
    }

    async fn handle_code_exec_completed(&mut self, exec_id: i64) {
        tracing::info!(conversation_id = self.id, exec_id, "code exec completed (stub)");
    }
}

impl PerConversationActor for ConversationActor {
    fn spawn(id: i64, app: tauri::AppHandle) -> tokio::sync::mpsc::UnboundedSender<BusEvent> {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let actor = Self {
            id,
            app,
            mailbox: rx,
            abort_handle: None,
            latched: true,
        };
        tokio::spawn(actor.run());
        tx
    }

    handles![
        DraftPromoted, MessageAppended, InterruptRequested,
        UnlatchRequested, UnlatchAll, TurnFinished,
        CodeExecRequested, CodeExecCompleted,
    ];
}

// ─── TitleActor ──────────────────────────────────────────────────────────────

/// Per-conversation actor that handles automatic title generation.
///
/// Reacts to:
/// - `MessageCreated` — sets a volatile title from the first message's text
/// - `TurnFinished { Complete }` — derives an LLM-generated title if still volatile
struct TitleActor {
    id: i64,
    app: tauri::AppHandle,
    mailbox: tokio::sync::mpsc::UnboundedReceiver<BusEvent>,
}

/// Maximum number of messages before we stop attempting LLM title derivation.
/// 4 turns = 2 user + 2 assistant messages.
const TITLE_DERIVE_MAX_MESSAGES: usize = 4;

impl TitleActor {
    async fn run(mut self) {
        while let Some(event) = self.mailbox.recv().await {
            self.handle(event).await;
        }
    }

    async fn handle(&self, event: BusEvent) {
        match event {
            BusEvent::MessageCreated { message_id, .. } => {
                self.volatile_title(message_id);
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

    /// Set a volatile title from the first message's text content.
    fn volatile_title(&self, message_id: i64) {
        let store = self.app.state::<Store>();
        let bus = self.app.state::<EventBus>();

        if store.message_count(self.id).unwrap_or(1) != 1 {
            return;
        }
        let msg = match store.find_message(message_id) {
            Ok(Some(m)) => m,
            _ => return,
        };
        let text = msg.text_content();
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
        let bus = self.app.state::<EventBus>();

        let conv = match store.find_conversation(self.id) {
            Ok(Some(c)) if c.title_volatile => c,
            _ => return,
        };

        let messages = match store.list_messages(self.id) {
            Ok(m) if !m.is_empty() && m.len() <= TITLE_DERIVE_MAX_MESSAGES => m,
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
        for msg in &messages {
            let content = msg.text_content();
            if content.is_empty() {
                continue;
            }
            let truncated: String = content.chars().take(500).collect();
            summary.push_str(msg.role.as_str());
            summary.push_str(": ");
            summary.push_str(&truncated);
            summary.push_str("\n\n");
        }

        let llm_messages = vec![llm::types::Message {
            role: llm::types::Role::User,
            content: llm::types::MessageContent::Text(format!(
                "Generate a concise title (3-7 words) for this conversation. \
                 Return ONLY the title text, no quotes, no explanation.\n\n{summary}"
            )),
        }];

        let stream_output = match module
            .stream(llm::StreamContext {
                config,
                conversation_id: 0,
                messages: llm_messages,
                model: title_model,
                session_id: None,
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

    handles![MessageCreated, TurnFinished];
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
    let bus = app.state::<EventBus>();
    let mut rx = bus.subscribe_internal();

    tauri::async_runtime::spawn(async move {
        let mut routes: HashMap<i64, Vec<ActorEntry>> = HashMap::new();

        loop {
            match rx.recv().await {
                Ok(event) => route_event(&app, &mut routes, event),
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
    bus: tauri::State<'_, EventBus>,
) {
    bus.subscribe(channel);
    tracing::info!("event bus: subscriber connected");
}

/// Emit a message status transition through the event bus.
pub(crate) fn emit_message_status(
    bus: &EventBus,
    conversation_id: i64,
    message_id: i64,
    status: MessageStatus,
) {
    bus.send(BusEvent::MessageStatus {
        conversation_id,
        message_id,
        status,
    });
}

/// Set a volatile title from the first text block if this is the first message.
pub(crate) fn auto_title_if_first_message(
    store: &Store,
    bus: &EventBus,
    conversation_id: i64,
    message_id: i64,
) {
    if store.message_count(conversation_id).unwrap_or(1) != 1 {
        return;
    }
    let msg = match store.find_message(message_id) {
        Ok(Some(m)) => m,
        _ => return,
    };
    let text = msg.text_content();
    if text.trim().is_empty() {
        return;
    }
    let title: String = text.chars().take(60).collect();
    let trimmed = title.trim();
    let _ = store.update_conversation_title(conversation_id, trimmed, true);
    bus.send(BusEvent::TitleUpdated {
        conversation_id,
        title: trimmed.to_owned(),
    });
}

/// Maximum number of messages before we stop attempting LLM title derivation.
/// 4 turns = 2 user + 2 assistant messages.
const TITLE_MAX_MESSAGES: usize = 4;

/// Derive a conversation title from the cheapest available model.
/// Runs asynchronously — never blocks the turn loop.
pub(crate) async fn derive_title(app: tauri::AppHandle, conversation_id: i64) {
    let store = app.state::<Store>();
    let registry = app.state::<ProviderRegistry>();
    let bus = app.state::<EventBus>();

    let conv = match store.find_conversation(conversation_id) {
        Ok(Some(c)) if c.title_volatile => c,
        _ => return,
    };

    let messages = match store.list_messages(conversation_id) {
        Ok(m) if !m.is_empty() && m.len() <= TITLE_MAX_MESSAGES => m,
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

    let config = match store.with_conn(|conn| module.get_config(conn, &conv.model.provider_id)) {
        Ok(mut c) => {
            // Inject work_dir for providers that spawn subprocesses
            let work_dir = std::env::temp_dir()
                .join("ronna-lightspeed")
                .join("title-gen");
            let _ = std::fs::create_dir_all(&work_dir);
            c["work_dir"] = serde_json::Value::String(work_dir.to_string_lossy().into_owned());
            c
        }
        Err(_) => return,
    };

    // Build a compact conversation summary for the title prompt
    let mut summary = String::new();
    for msg in &messages {
        let content = msg.text_content();
        if content.is_empty() {
            continue;
        }
        let truncated: String = content.chars().take(500).collect();
        summary.push_str(msg.role.as_str());
        summary.push_str(": ");
        summary.push_str(&truncated);
        summary.push_str("\n\n");
    }

    let llm_messages = vec![llm::types::Message {
        role: llm::types::Role::User,
        content: llm::types::MessageContent::Text(format!(
            "Generate a concise title (3-7 words) for this conversation. \
             Return ONLY the title text, no quotes, no explanation.\n\n{summary}"
        )),
    }];

    let stream_output = match module
        .stream(llm::StreamContext {
            config,
            conversation_id: 0,
            messages: llm_messages,
            model: title_model,
            session_id: None,
        })
        .await
    {
        Ok(o) => o,
        Err(e) => {
            tracing::warn!(conversation_id, error = %e, "title derivation failed");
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

    // Check volatile flag again — user may have set a title while we were working
    if let Ok(Some(c)) = store.find_conversation(conversation_id) {
        if !c.title_volatile {
            return;
        }
    }

    let _ = store.update_conversation_title(conversation_id, title, false);
    bus.send(BusEvent::TitleUpdated {
        conversation_id,
        title: title.to_owned(),
    });
    tracing::info!(conversation_id, title, "title derived");
}

const SYSTEM_PROMPT: &str = "\
You are a helpful assistant inside Ronna Lightspeed, a desktop AI application. \
Respond concisely and directly.";

/// Error-handling wrapper for the background stream task.
///
/// Clears the stream on the conversation actor, determines the turn outcome,
/// emits TurnFinished, and triggers title derivation on normal completion.
pub(crate) async fn run_chat_stream(app: tauri::AppHandle, conversation_id: i64) {
    tracing::debug!(conversation_id, "stream task started");

    let result = run_chat_stream_inner(&app, conversation_id).await;

    let conversations = app.state::<Conversations>();
    let bus = app.state::<EventBus>();

    // Check interrupted flag before cleanup (clear_stream resets it)
    let was_interrupted = conversations.with(conversation_id, |conv| {
        let interrupted = conv.was_interrupted();
        conv.clear_stream();
        interrupted
    });

    let outcome = match result {
        Ok(stop_reason) => {
            if was_interrupted {
                TurnOutcome::Interrupted
            } else {
                match stop_reason {
                    Some(llm::types::StopReason::EndTurn) | None => TurnOutcome::Complete,
                    Some(llm::types::StopReason::MaxTokens) => {
                        bus.send(BusEvent::StreamError {
                            conversation_id,
                            error: "Context window limit reached".into(),
                        });
                        TurnOutcome::MaxTokens
                    }
                    Some(llm::types::StopReason::ToolUse) => TurnOutcome::ToolUse,
                }
            }
        }
        Err(e) => {
            tracing::error!(conversation_id, error = %e, "stream task failed");
            bus.send(BusEvent::StreamError {
                conversation_id,
                error: e.clone(),
            });
            TurnOutcome::Error(e)
        }
    };

    if outcome == TurnOutcome::Complete {
        tokio::spawn(derive_title(app.clone(), conversation_id));
    }

    bus.send(BusEvent::TurnFinished {
        conversation_id,
        outcome,
    });
}

/// Status-driven turn loop. Each step reads state from the DB, transitions
/// to the next status, persists, and emits through the bus. The frontend
/// derives its entire UI state from these events.
async fn run_chat_stream_inner(
    app: &tauri::AppHandle,
    conversation_id: i64,
) -> Result<Option<llm::types::StopReason>, String> {
    let store = app.state::<Store>();
    let registry = app.state::<ProviderRegistry>();
    let bus = app.state::<EventBus>();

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

    // --- Read messages and transition user message ---
    let db_messages = store
        .list_messages(conversation_id)
        .map_err(|e| e.to_string())?;

    let last = db_messages.last().ok_or("no messages in conversation")?;
    let user_msg_id = last.id;
    let is_user_staged =
        last.role == chat::MessageRole::User && last.status == chat::MessageStatus::Staged;

    if is_user_staged {
        let (seq, ts) = bus.next_seq();
        store
            .update_message_status(user_msg_id, chat::MessageStatus::Sending, seq as i64, ts as i64)
            .map_err(|e| e.to_string())?;
        emit_message_status(&bus, conversation_id, user_msg_id, chat::MessageStatus::Sending);
    }

    // --- Build LLM messages via provider rendering ---
    let mut llm_messages: Vec<llm::types::Message> = Vec::with_capacity(db_messages.len() + 1);

    llm_messages.push(llm::types::Message {
        role: llm::types::Role::System,
        content: llm::types::MessageContent::Text(SYSTEM_PROMPT.into()),
    });

    let provider_type = &instance.provider_type;

    for m in &db_messages {
        let role = match m.role {
            chat::MessageRole::System => llm::types::Role::System,
            chat::MessageRole::Assistant => llm::types::Role::Assistant,
            chat::MessageRole::User => llm::types::Role::User,
        };

        // Check provider cache first, then render and cache
        let content = match store
            .get_cached_representation(m.id, provider_type)
            .ok()
            .flatten()
        {
            Some(cached) => cached,
            None => {
                let rendered = module.render_message(&m.blocks);
                let _ = store.cache_representation(m.id, provider_type, &rendered);
                rendered
            }
        };

        llm_messages.push(llm::types::Message { role, content });
    }

    tracing::debug!(conversation_id, msg_count = db_messages.len(), "stream: transmitting to provider");

    // --- Transmit to provider ---
    let stream_output = module
        .stream(llm::StreamContext {
            config,
            conversation_id,
            messages: llm_messages,
            model: conv.model.external_id,
            session_id,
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

    // --- User message: sending → sent ---
    if is_user_staged {
        let (seq, ts) = bus.next_seq();
        store
            .update_message_status(user_msg_id, chat::MessageStatus::Sent, seq as i64, ts as i64)
            .map_err(|e| e.to_string())?;
        emit_message_status(&bus, conversation_id, user_msg_id, chat::MessageStatus::Sent);
    }

    // --- Create empty assistant message (status: created) ---
    let assistant_id = store
        .insert_message(conversation_id, "assistant", "")
        .map_err(|e| e.to_string())?;

    bus.send(BusEvent::MessageCreated {
        conversation_id,
        message_id: assistant_id,
    });

    // created → waiting_for_response
    {
        let (seq, ts) = bus.next_seq();
        store
            .update_message_status(assistant_id, chat::MessageStatus::WaitingForResponse, seq as i64, ts as i64)
            .map_err(|e| e.to_string())?;
        emit_message_status(&bus, conversation_id, assistant_id, chat::MessageStatus::WaitingForResponse);
    }

    // --- Consume stream events ---
    let mut events = stream_output.events;
    let mut receiving = false;
    let mut final_stop_reason: Option<llm::types::StopReason> = None;

    // Block tracking — blocks are created dynamically as stream events arrive.
    // Position increments for each new block so ordering is preserved.
    let mut next_position: i64 = 0;
    let mut current_text_block: Option<i64> = None;
    let mut current_thinking_block: Option<i64> = None;
    let mut text_block_ids: Vec<i64> = Vec::new();
    let mut thinking_block_ids: Vec<i64> = Vec::new();
    let mut content_final_received = false;

    while let Some(event) = events.next().await {
        match event {
            Ok(llm::types::StreamEvent::Connected) => {
                tracing::debug!(conversation_id, "stream: connected");
            }

            // --- Text blocks ---

            Ok(llm::types::StreamEvent::TextBlockStart) => {
                let block_id = store
                    .insert_text_block(assistant_id, next_position)
                    .map_err(|e| e.to_string())?;
                text_block_ids.push(block_id);
                current_text_block = Some(block_id);
                next_position += 1;

                bus.send(BusEvent::TextBlockStart {
                    conversation_id,
                    message_id: assistant_id,
                });
            }

            Ok(llm::types::StreamEvent::TextDelta { text }) => {
                // First content event: waiting_for_response → receiving_response
                if !receiving {
                    receiving = true;
                    let (seq, ts) = bus.next_seq();
                    store
                        .update_message_status(
                            assistant_id,
                            chat::MessageStatus::ReceivingResponse,
                            seq as i64,
                            ts as i64,
                        )
                        .map_err(|e| e.to_string())?;
                    emit_message_status(
                        &bus,
                        conversation_id,
                        assistant_id,
                        chat::MessageStatus::ReceivingResponse,
                    );
                }

                // Lazy text block creation for providers that don't emit TextBlockStart
                if current_text_block.is_none() {
                    let block_id = store
                        .insert_text_block(assistant_id, next_position)
                        .map_err(|e| e.to_string())?;
                    text_block_ids.push(block_id);
                    current_text_block = Some(block_id);
                    next_position += 1;

                    bus.send(BusEvent::TextBlockStart {
                        conversation_id,
                        message_id: assistant_id,
                    });
                }

                let block_id = current_text_block.unwrap();
                let (seq, ts) = bus.next_seq();
                store
                    .append_block_text(block_id, &text, seq as i64, ts as i64)
                    .map_err(|e| e.to_string())?;

                bus.send(BusEvent::TextDelta {
                    conversation_id,
                    message_id: assistant_id,
                    text,
                });
            }

            // --- Thinking blocks ---

            Ok(llm::types::StreamEvent::ThinkingStart) => {
                // First content event: waiting_for_response → receiving_response
                if !receiving {
                    receiving = true;
                    let (seq, ts) = bus.next_seq();
                    store
                        .update_message_status(
                            assistant_id,
                            chat::MessageStatus::ReceivingResponse,
                            seq as i64,
                            ts as i64,
                        )
                        .map_err(|e| e.to_string())?;
                    emit_message_status(
                        &bus,
                        conversation_id,
                        assistant_id,
                        chat::MessageStatus::ReceivingResponse,
                    );
                }

                let block_id = store
                    .insert_thinking_block(assistant_id, next_position)
                    .map_err(|e| e.to_string())?;
                thinking_block_ids.push(block_id);
                current_thinking_block = Some(block_id);
                // A new thinking block invalidates the current text block —
                // the next TextBlockStart or TextDelta will create a new one.
                current_text_block = None;
                next_position += 1;

                bus.send(BusEvent::ThinkingBlockStart {
                    conversation_id,
                    message_id: assistant_id,
                });
            }

            Ok(llm::types::StreamEvent::ThinkingDelta { text }) => {
                if let Some(block_id) = current_thinking_block {
                    let (seq, ts) = bus.next_seq();
                    store
                        .append_block_text(block_id, &text, seq as i64, ts as i64)
                        .map_err(|e| e.to_string())?;

                    bus.send(BusEvent::ThinkingDelta {
                        conversation_id,
                        message_id: assistant_id,
                        text,
                    });
                }
            }

            Ok(llm::types::StreamEvent::ThinkingEnd) => {
                current_thinking_block = None;

                bus.send(BusEvent::ThinkingBlockDone {
                    conversation_id,
                    message_id: assistant_id,
                });
            }

            // --- Data integrity final persist ---

            Ok(llm::types::StreamEvent::ContentFinal { blocks }) => {
                // Match blocks by type-relative index to their DB block IDs.
                let mut thinking_idx = 0usize;
                let mut text_idx = 0usize;

                for block in &blocks {
                    match block {
                        llm::types::FinalContentBlock::Thinking { text } => {
                            if let Some(&block_id) = thinking_block_ids.get(thinking_idx) {
                                let (seq, ts) = bus.next_seq();
                                let _ = store.set_block_text(block_id, text, seq as i64, ts as i64);
                            }
                            thinking_idx += 1;
                        }
                        llm::types::FinalContentBlock::Text { text } => {
                            if let Some(&block_id) = text_block_ids.get(text_idx) {
                                let (seq, ts) = bus.next_seq();
                                let _ = store.set_block_text(block_id, text, seq as i64, ts as i64);
                            }
                            text_idx += 1;
                        }
                    }
                }
                content_final_received = true;
                tracing::debug!(conversation_id, "stream: ContentFinal persisted");
            }

            Ok(llm::types::StreamEvent::TextFinal { text }) => {
                // Fallback for providers that emit TextFinal (result event).
                // Only persist if ContentFinal wasn't received (avoid double-write).
                if !content_final_received {
                    if let Some(&block_id) = text_block_ids.last() {
                        tracing::debug!(conversation_id, len = text.len(), "stream: TextFinal fallback persist");
                        let (seq, ts) = bus.next_seq();
                        let _ = store.set_block_text(block_id, &text, seq as i64, ts as i64);
                    }
                }
            }

            // --- Message lifecycle ---

            Ok(llm::types::StreamEvent::MessageEnd { usage, stop_reason }) => {
                let reason_str = match stop_reason {
                    llm::types::StopReason::EndTurn => "end_turn",
                    llm::types::StopReason::ToolUse => "tool_use",
                    llm::types::StopReason::MaxTokens => "max_tokens",
                };

                let (seq, ts) = bus.next_seq();
                store
                    .update_message_stop_reason(assistant_id, reason_str, seq as i64, ts as i64)
                    .map_err(|e| e.to_string())?;
                let (seq, ts) = bus.next_seq();
                store
                    .update_message_status(assistant_id, chat::MessageStatus::Complete, seq as i64, ts as i64)
                    .map_err(|e| e.to_string())?;
                emit_message_status(&bus, conversation_id, assistant_id, chat::MessageStatus::Complete);

                bus.send(BusEvent::StreamDone {
                    conversation_id,
                    message_id: assistant_id,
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
            other => {
                tracing::debug!(conversation_id, event = ?other, "unhandled stream event");
            }
        }
    }

    // Stream ended without MessageEnd — mark complete anyway
    if final_stop_reason.is_none() {
        tracing::warn!(conversation_id, "stream ended without MessageEnd");
        let (seq, ts) = bus.next_seq();
        store
            .update_message_status(assistant_id, chat::MessageStatus::Complete, seq as i64, ts as i64)
            .map_err(|e| e.to_string())?;
        emit_message_status(&bus, conversation_id, assistant_id, chat::MessageStatus::Complete);
        bus.send(BusEvent::StreamDone {
            conversation_id,
            message_id: assistant_id,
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
    bus: tauri::State<'_, EventBus>,
) -> Result<(), String> {
    bus.send(BusEvent::InterruptRequested { conversation_id });
    Ok(())
}

/// IPC: unlatch a single conversation so it can process events.
#[tauri::command]
pub(crate) fn unlatch_conversation(
    conversation_id: i64,
    bus: tauri::State<'_, EventBus>,
) -> Result<(), String> {
    bus.send(BusEvent::UnlatchRequested { conversation_id });
    Ok(())
}

/// IPC: unlatch all conversations at once.
#[tauri::command]
pub(crate) fn unlatch_all(
    bus: tauri::State<'_, EventBus>,
) -> Result<(), String> {
    bus.send(BusEvent::UnlatchAll {});
    Ok(())
}

/// IPC: promote a saved draft and start the turn loop.
///
/// Pure intent — emits `DraftPromoted` on the bus. The conversation actor
/// handles the actual promotion, message creation, and stream start.
#[tauri::command]
pub(crate) fn promote_draft(
    conversation_id: i64,
    bus: tauri::State<'_, EventBus>,
) -> Result<(), String> {
    bus.send(BusEvent::DraftPromoted { conversation_id });
    Ok(())
}

/// IPC: append a user message directly (bypasses draft system).
///
/// Pure intent — emits `MessageAppended` on the bus. The conversation actor
/// handles insertion, message creation event, and stream start.
#[tauri::command]
pub(crate) fn append_user_message(
    conversation_id: i64,
    blocks: Vec<InputBlock>,
    bus: tauri::State<'_, EventBus>,
) -> Result<(), String> {
    bus.send(BusEvent::MessageAppended {
        conversation_id,
        blocks,
    });
    Ok(())
}
