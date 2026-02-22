pub mod actions;
pub mod agent;
pub mod chat;
pub mod context;
pub mod lattice;
pub mod llm;
pub mod project;
pub mod sandbox;
pub mod session;
pub mod skills;
pub mod store;
pub mod worktree;
mod platform;

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use futures::StreamExt;
use tokio::task::AbortHandle;

use chat::{
    BranchPoint, BusEvent, ChatMessage, Conversation, ConversationState, DraftBlock,
    InactiveReason, InputBlock, ModelEntry, StreamUsage,
};
use llm::ProviderRegistry;
use platform::Platform;
use project::tracked::TrackedProject;
use session::manager::SessionManager;
use session::types::SessionInfo;
use store::{ProviderInstance, Store};
use tauri::{Emitter, Manager};
use tracing_subscriber::{fmt, EnvFilter};

const EVENT_AGENT_STATUS: &str = "agent-status";

/// Tracks active conversation stream tasks so they can be interrupted.
struct ConversationTasks {
    handles: Mutex<HashMap<i64, AbortHandle>>,
    /// Conversations that received a graceful interrupt signal.
    /// Checked by `run_chat_stream` to set `Interrupted` instead of `Stop`.
    interrupted: Mutex<HashSet<i64>>,
}

impl ConversationTasks {
    fn new() -> Self {
        Self {
            handles: Mutex::new(HashMap::new()),
            interrupted: Mutex::new(HashSet::new()),
        }
    }

    fn register(&self, conversation_id: i64, handle: AbortHandle) {
        self.handles.lock().unwrap().insert(conversation_id, handle);
    }

    fn remove(&self, conversation_id: i64) {
        self.handles.lock().unwrap().remove(&conversation_id);
        self.interrupted.lock().unwrap().remove(&conversation_id);
    }

    fn abort(&self, conversation_id: i64) -> bool {
        if let Some(handle) = self.handles.lock().unwrap().remove(&conversation_id) {
            handle.abort();
            true
        } else {
            false
        }
    }

    fn mark_interrupted(&self, conversation_id: i64) {
        self.interrupted.lock().unwrap().insert(conversation_id);
    }

    fn was_interrupted(&self, conversation_id: i64) -> bool {
        self.interrupted.lock().unwrap().contains(&conversation_id)
    }

    fn is_active(&self, conversation_id: i64) -> bool {
        self.handles.lock().unwrap().contains_key(&conversation_id)
    }
}

/// Global event bus — single IPC channel for all conversation events.
///
/// The frontend subscribes once at startup via `subscribe_event_bus`.
/// Any backend component (stream task, agent runtime, session manager)
/// can push typed events through it. Events are multiplexed by
/// conversation ID.
struct EventBus {
    channel: Mutex<Option<tauri::ipc::Channel<serde_json::Value>>>,
    seq: std::sync::atomic::AtomicU64,
}

impl EventBus {
    fn new() -> Self {
        Self {
            channel: Mutex::new(None),
            seq: std::sync::atomic::AtomicU64::new(1),
        }
    }

    fn subscribe(&self, channel: tauri::ipc::Channel<serde_json::Value>) {
        *self.channel.lock().unwrap() = Some(channel);
    }

    /// Allocate a (seq, ts) pair without sending. Use this when the DB
    /// write must happen before the bus event but both need the same seq.
    fn next_seq(&self) -> (u64, u64) {
        let seq = self.seq.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos() as u64;
        (seq, ts)
    }

    /// Assign a monotonic sequence number and send the event.
    /// Returns the assigned seq.
    fn send(&self, event: BusEvent) -> u64 {
        let seq = self.seq.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if let Some(ch) = self.channel.lock().unwrap().as_ref() {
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

#[tauri::command]
fn subscribe_event_bus(
    channel: tauri::ipc::Channel<serde_json::Value>,
    bus: tauri::State<'_, EventBus>,
) {
    bus.subscribe(channel);
    tracing::info!("event bus: subscriber connected");
}

const SYSTEM_PROMPT: &str = "\
You are a helpful assistant inside Ronna Lightspeed, a desktop AI application. \
Respond concisely and directly.";

#[tauri::command]
fn log_frontend(tag: String, msg: String) {
    tracing::info!(tag, msg, "frontend");
}

// --- Desktop hints ---

#[tauri::command]
fn show_window_controls() -> bool {
    !platform::wayland::compositor_supports_ssd()
}

// --- Provider commands (new module architecture) ---

#[tauri::command]
async fn probe_provider(
    type_id: String,
    registry: tauri::State<'_, ProviderRegistry>,
) -> Result<serde_json::Value, String> {
    let module = registry
        .get(&type_id)
        .ok_or_else(|| format!("unknown provider type: {type_id}"))?;

    module.probe().await.map_err(|e| e.to_string())
}

#[derive(serde::Serialize)]
struct ProviderInstanceRow {
    #[serde(flatten)]
    instance: ProviderInstance,
    subtitle: Option<String>,
}

#[tauri::command]
fn list_provider_instances(
    store: tauri::State<'_, Store>,
    registry: tauri::State<'_, ProviderRegistry>,
) -> Result<Vec<ProviderInstanceRow>, String> {
    let instances = store.list_provider_instances().map_err(|e| e.to_string())?;

    let rows = store.with_conn(|conn| {
        Ok(instances
            .into_iter()
            .map(|inst| {
                let subtitle = registry
                    .get(&inst.provider_type)
                    .and_then(|m| m.summary(conn, &inst.id).ok().flatten());
                ProviderInstanceRow {
                    instance: inst,
                    subtitle,
                }
            })
            .collect())
    }).map_err(|e: store::StoreError| e.to_string())?;

    Ok(rows)
}

#[tauri::command]
fn get_provider_config(
    provider_id: String,
    store: tauri::State<'_, Store>,
    registry: tauri::State<'_, ProviderRegistry>,
) -> Result<serde_json::Value, String> {
    let instance = store
        .find_provider_instance(&provider_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("provider {provider_id} not found"))?;

    let module = registry
        .get(&instance.provider_type)
        .ok_or_else(|| format!("unknown provider type: {}", instance.provider_type))?;

    store.with_conn(|conn| module.get_config(conn, &provider_id))
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn save_provider_instance(
    id: String,
    type_id: String,
    name: String,
    config: serde_json::Value,
    store: tauri::State<'_, Store>,
    registry: tauri::State<'_, ProviderRegistry>,
) -> Result<(), String> {
    let module = registry
        .get(&type_id)
        .ok_or_else(|| format!("unknown provider type: {type_id}"))?;

    store
        .save_provider_instance(&ProviderInstance {
            id: id.clone(),
            provider_type: type_id,
            name,
        })
        .map_err(|e| e.to_string())?;

    store.with_conn(|conn| module.save_config(conn, &id, config))
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn delete_provider_instance(
    provider_id: String,
    store: tauri::State<'_, Store>,
    registry: tauri::State<'_, ProviderRegistry>,
) -> Result<(), String> {
    let instance = store
        .find_provider_instance(&provider_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("provider {provider_id} not found"))?;

    if let Some(module) = registry.get(&instance.provider_type) {
        let _ = store.with_conn(|conn| module.delete_config(conn, &provider_id));
    }

    store
        .delete_provider_instance(&provider_id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn list_models(
    provider_id: String,
    store: tauri::State<'_, Store>,
    registry: tauri::State<'_, ProviderRegistry>,
) -> Result<Vec<llm::types::ModelInfo>, String> {
    let instance = store
        .find_provider_instance(&provider_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("provider {provider_id} not found"))?;

    let module = registry
        .get(&instance.provider_type)
        .ok_or_else(|| format!("unknown provider type: {}", instance.provider_type))?;

    let config = store.with_conn(|conn| module.get_config(conn, &provider_id))
        .map_err(|e| e.to_string())?;

    module.list_models(config).await.map_err(|e| {
        tracing::warn!(provider_id, error = %e, "list_models failed");
        e.to_string()
    })
}

#[tauri::command]
async fn list_all_models(
    store: tauri::State<'_, Store>,
    registry: tauri::State<'_, ProviderRegistry>,
) -> Result<Vec<ModelEntry>, String> {
    let instances = store.list_provider_instances().map_err(|e| e.to_string())?;

    let mut all_models = Vec::new();

    for inst in &instances {
        let module = match registry.get(&inst.provider_type) {
            Some(m) => m,
            None => continue,
        };

        let config = match store.with_conn(|conn| module.get_config(conn, &inst.id)) {
            Ok(c) => c,
            Err(_) => continue,
        };

        match module.list_models(config).await {
            Ok(models) => {
                for m in models {
                    all_models.push(ModelEntry {
                        id: None,
                        external_id: m.id,
                        display_name: m.name,
                        vendor: m.vendor,
                        provider_id: inst.id.clone(),
                        provider_name: inst.name.clone(),
                    });
                }
            }
            Err(e) => {
                tracing::warn!(
                    provider_id = inst.id,
                    error = %e,
                    "failed to list models, skipping"
                );
            }
        }
    }

    Ok(all_models)
}

#[tauri::command]
async fn provider_preflight(
    provider_id: String,
    on_progress: tauri::ipc::Channel<String>,
    store: tauri::State<'_, Store>,
    registry: tauri::State<'_, ProviderRegistry>,
) -> Result<(), String> {
    let instance = store
        .find_provider_instance(&provider_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("provider {provider_id} not found"))?;

    let module = registry
        .get(&instance.provider_type)
        .ok_or_else(|| format!("unknown provider type: {}", instance.provider_type))?;

    let config = store.with_conn(|conn| module.get_config(conn, &provider_id))
        .map_err(|e| e.to_string())?;

    let channel = on_progress.clone();
    let progress: Box<dyn Fn(String) + Send + Sync> = Box::new(move |msg| {
        let _ = channel.send(msg);
    });

    let updated_config = module
        .preflight(config, progress)
        .await
        .map_err(|e| e.to_string())?;

    store.with_conn(|conn| module.save_config(conn, &provider_id, updated_config))
        .map_err(|e| e.to_string())?;

    Ok(())
}

#[tauri::command]
fn recent_models(
    limit: usize,
    store: tauri::State<'_, Store>,
) -> Result<Vec<ModelEntry>, String> {
    store.recent_models(limit).map_err(|e| e.to_string())
}

#[tauri::command]
fn frequent_models(
    limit: usize,
    exclude_ids: Vec<i64>,
    store: tauri::State<'_, Store>,
) -> Result<Vec<ModelEntry>, String> {
    store.frequent_models(limit, &exclude_ids).map_err(|e| e.to_string())
}

// --- Project commands ---

#[tauri::command]
fn list_projects(store: tauri::State<'_, Store>) -> Result<Vec<TrackedProject>, String> {
    store.list_projects().map_err(|e| e.to_string())
}

#[tauri::command]
fn add_project(project: TrackedProject, store: tauri::State<'_, Store>) -> Result<(), String> {
    store.add_project(&project).map_err(|e| e.to_string())
}

#[tauri::command]
fn untrack_project(project_id: String, store: tauri::State<'_, Store>) -> Result<(), String> {
    store.untrack_project(&project_id).map_err(|e| e.to_string())
}

// --- Session commands ---

#[tauri::command]
async fn create_session(
    project_path: String,
    store: tauri::State<'_, Store>,
    manager: tauri::State<'_, SessionManager>,
) -> Result<String, String> {
    let config = session::types::SessionConfig {
        project_path: project_path.into(),
    };
    let id = manager.create(config, &store).await?;
    Ok(id.0.to_string())
}

#[tauri::command]
fn list_profiles(project_path: String) -> Result<Vec<session::profile::SessionProfile>, String> {
    Ok(session::profile::available_profiles(project_path.as_ref()))
}

#[tauri::command]
async fn start_session(
    app: tauri::AppHandle,
    session_id: String,
    profile_id: String,
    branch: Option<String>,
    store: tauri::State<'_, Store>,
    manager: tauri::State<'_, SessionManager>,
) -> Result<(), String> {
    let uuid = uuid::Uuid::parse_str(&session_id).map_err(|e| e.to_string())?;
    let id = session::types::SessionId(uuid);

    manager
        .start_session(&id, &profile_id, branch, &store)
        .await?;

    for (agent_id, _role) in manager.agent_info(&id).await {
        let _ = app.emit(
            EVENT_AGENT_STATUS,
            serde_json::json!({
                "session_id": id.to_string(),
                "agent_id": agent_id.to_string(),
                "state": "idle"
            }),
        );
    }

    Ok(())
}

#[tauri::command]
async fn list_sessions(
    manager: tauri::State<'_, SessionManager>,
) -> Result<Vec<SessionInfo>, String> {
    Ok(manager.list().await)
}

#[tauri::command]
async fn destroy_session(
    session_id: String,
    store: tauri::State<'_, Store>,
    manager: tauri::State<'_, SessionManager>,
) -> Result<(), String> {
    let uuid = uuid::Uuid::parse_str(&session_id).map_err(|e| e.to_string())?;
    let id = session::types::SessionId(uuid);
    manager.destroy(&id, &store).await?;
    Ok(())
}

// --- Chat commands ---

#[tauri::command]
fn create_conversation(
    provider_id: String,
    external_id: String,
    display_name: String,
    vendor: String,
    store: tauri::State<'_, Store>,
) -> Result<Conversation, String> {
    let id = store
        .create_conversation(&provider_id, &external_id, &display_name, &vendor)
        .map_err(|e| e.to_string())?;

    store
        .find_conversation(id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "conversation not found after creation".into())
}

#[tauri::command]
fn list_conversations(store: tauri::State<'_, Store>) -> Result<Vec<Conversation>, String> {
    store.list_conversations().map_err(|e| e.to_string())
}

#[tauri::command]
fn delete_conversation(
    conversation_id: i64,
    store: tauri::State<'_, Store>,
) -> Result<(), String> {
    store
        .delete_conversation(conversation_id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn list_messages(
    conversation_id: i64,
    store: tauri::State<'_, Store>,
) -> Result<Vec<ChatMessage>, String> {
    store
        .list_messages(conversation_id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn find_message(
    message_id: i64,
    store: tauri::State<'_, Store>,
) -> Result<Option<ChatMessage>, String> {
    store
        .find_message(message_id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn fork_conversation(
    conversation_id: i64,
    message_id: i64,
    provider_id: Option<String>,
    external_id: Option<String>,
    display_name: Option<String>,
    vendor: Option<String>,
    store: tauri::State<'_, Store>,
) -> Result<Conversation, String> {
    let fork_id = store
        .fork_conversation(
            conversation_id,
            message_id,
            provider_id.as_deref(),
            external_id.as_deref(),
            display_name.as_deref(),
            vendor.as_deref(),
        )
        .map_err(|e| e.to_string())?;

    store
        .find_conversation(fork_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "forked conversation not found after creation".into())
}

#[tauri::command]
fn unlink_conversation(
    conversation_id: i64,
    store: tauri::State<'_, Store>,
) -> Result<(), String> {
    store
        .unlink_conversation(conversation_id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn list_branch_points(
    conversation_id: i64,
    store: tauri::State<'_, Store>,
) -> Result<Vec<BranchPoint>, String> {
    store
        .branch_points(conversation_id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn save_draft(
    conversation_id: i64,
    blocks: Vec<InputBlock>,
    store: tauri::State<'_, Store>,
) -> Result<(), String> {
    store
        .save_draft(conversation_id, &blocks)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn load_draft(
    conversation_id: i64,
    store: tauri::State<'_, Store>,
) -> Result<Vec<DraftBlock>, String> {
    store
        .load_draft(conversation_id)
        .map_err(|e| e.to_string())
}

/// Promote a saved draft to a user message and optionally resume the
/// conversation's turn loop. This is the submit path — content is already
/// persisted via auto-save, submit is a state transition.
#[tauri::command]
async fn promote_draft(
    app: tauri::AppHandle,
    conversation_id: i64,
    resume_conversation: bool,
    store: tauri::State<'_, Store>,
    tasks: tauri::State<'_, ConversationTasks>,
    bus: tauri::State<'_, EventBus>,
) -> Result<i64, String> {
    tracing::info!(conversation_id, resume_conversation, "promoting draft");

    if tasks.is_active(conversation_id) {
        return Err("conversation is already active".into());
    }

    // Promote: draft blocks → message blocks in a single transaction
    let user_msg_id = store
        .promote_draft(conversation_id)
        .map_err(|e| e.to_string())?;
    tracing::debug!(conversation_id, user_msg_id, "draft promoted to message");

    // Signal the frontend — it fetches the message content by ID
    bus.send(BusEvent::MessageCreated {
        conversation_id,
        message_id: user_msg_id,
    });

    // Auto-title from first text block of the new message
    auto_title_if_first_message(&store, &bus, conversation_id, user_msg_id);

    if resume_conversation {
        // Activate conversation and spawn stream task
        store
            .update_conversation_state(conversation_id, ConversationState::Active, None)
            .map_err(|e| e.to_string())?;

        bus.send(BusEvent::ConversationState {
            conversation_id,
            state: ConversationState::Active,
            reason: None,
        });

        let handle = tokio::spawn(run_chat_stream(app, conversation_id));
        tasks.register(conversation_id, handle.abort_handle());
    }

    Ok(user_msg_id)
}

/// Direct message append — bypasses the draft system. Used for programmatic
/// operations (forks, tool results) where there's no composer draft.
#[tauri::command]
async fn append_user_message(
    app: tauri::AppHandle,
    conversation_id: i64,
    blocks: Vec<InputBlock>,
    store: tauri::State<'_, Store>,
    tasks: tauri::State<'_, ConversationTasks>,
    bus: tauri::State<'_, EventBus>,
) -> Result<i64, String> {
    tracing::info!(conversation_id, block_count = blocks.len(), "direct message append");

    if tasks.is_active(conversation_id) {
        return Err("conversation is already active".into());
    }

    if blocks.is_empty() {
        return Err("message must have at least one block".into());
    }

    let user_msg_id = store
        .insert_user_message(conversation_id, &blocks)
        .map_err(|e| e.to_string())?;

    bus.send(BusEvent::MessageCreated {
        conversation_id,
        message_id: user_msg_id,
    });

    auto_title_if_first_message(&store, &bus, conversation_id, user_msg_id);

    // Activate and stream
    store
        .update_conversation_state(conversation_id, ConversationState::Active, None)
        .map_err(|e| e.to_string())?;

    bus.send(BusEvent::ConversationState {
        conversation_id,
        state: ConversationState::Active,
        reason: None,
    });

    let handle = tokio::spawn(run_chat_stream(app, conversation_id));
    tasks.register(conversation_id, handle.abort_handle());

    Ok(user_msg_id)
}

/// Set a volatile title from the first text block if this is the first message.
fn auto_title_if_first_message(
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

/// Error-handling wrapper for the background stream task.
/// Owns the conversation lifecycle: active → inactive(stop|error).
async fn run_chat_stream(app: tauri::AppHandle, conversation_id: i64) {
    tracing::debug!(conversation_id, "stream task started");

    let result = run_chat_stream_inner(&app, conversation_id).await;

    let store = app.state::<Store>();
    let tasks = app.state::<ConversationTasks>();
    let bus = app.state::<EventBus>();

    // Check interrupted flag before cleanup (remove clears it)
    let was_interrupted = tasks.was_interrupted(conversation_id);
    tasks.remove(conversation_id);

    // Set final conversation state based on outcome and stop reason
    match result {
        Ok(stop_reason) => {
            let (state, reason) = if was_interrupted {
                (ConversationState::Inactive, InactiveReason::Interrupted)
            } else {
                match stop_reason {
                    Some(llm::types::StopReason::EndTurn) | None => {
                        (ConversationState::Inactive, InactiveReason::Stop)
                    }
                    Some(llm::types::StopReason::MaxTokens) => {
                        bus.send(BusEvent::StreamError {
                            conversation_id,
                            error: "Context window limit reached".into(),
                        });
                        (ConversationState::Inactive, InactiveReason::Error)
                    }
                    Some(llm::types::StopReason::ToolUse) => {
                        tracing::info!(conversation_id, "tool_use requested but not yet implemented, latching");
                        (ConversationState::Inactive, InactiveReason::Latch)
                    }
                }
            };

            let _ = store.update_conversation_state(conversation_id, state, Some(reason));
            bus.send(BusEvent::ConversationState {
                conversation_id,
                state: ConversationState::Inactive,
                reason: Some(reason),
            });

            // Attempt LLM title derivation after successful completion
            if reason == InactiveReason::Stop {
                tokio::spawn(derive_title(app.clone(), conversation_id));
            }
        }
        Err(e) => {
            tracing::error!(conversation_id, error = %e, "stream task failed");

            // Only set error state if the conversation is still active
            // (an interrupt may have already set it to inactive)
            if let Ok(Some(conv)) = store.find_conversation(conversation_id) {
                if conv.state == ConversationState::Active {
                    let _ = store.update_conversation_state(
                        conversation_id,
                        ConversationState::Inactive,
                        Some(InactiveReason::Error),
                    );
                    bus.send(BusEvent::ConversationState {
                        conversation_id,
                        state: ConversationState::Inactive,
                        reason: Some(InactiveReason::Error),
                    });
                }
            }

            bus.send(BusEvent::StreamError {
                conversation_id,
                error: e,
            });
        }
    }
}

/// Emit a message status transition through the event bus.
fn emit_message_status(
    bus: &EventBus,
    conversation_id: i64,
    message_id: i64,
    status: chat::MessageStatus,
) {
    bus.send(BusEvent::MessageStatus {
        conversation_id,
        message_id,
        status,
    });
}

/// Maximum number of messages before we stop attempting LLM title derivation.
/// 4 turns = 2 user + 2 assistant messages.
const TITLE_MAX_MESSAGES: usize = 4;

/// Derive a conversation title from the cheapest available model.
/// Runs asynchronously — never blocks the turn loop.
async fn derive_title(app: tauri::AppHandle, conversation_id: i64) {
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

// --- Conversation state commands ---

#[tauri::command]
async fn interrupt_conversation(
    conversation_id: i64,
    store: tauri::State<'_, Store>,
    registry: tauri::State<'_, ProviderRegistry>,
    tasks: tauri::State<'_, ConversationTasks>,
    bus: tauri::State<'_, EventBus>,
) -> Result<(), String> {
    // Resolve the provider module to check for graceful interrupt support
    let module = store
        .find_conversation(conversation_id)
        .ok()
        .flatten()
        .and_then(|conv| {
            store.find_provider_instance(&conv.model.provider_id).ok().flatten()
        })
        .and_then(|inst| registry.get(&inst.provider_type));

    if let Some(module) = module.filter(|m| m.supports_interrupt()) {
        // Graceful: signal the provider, let the stream wind down naturally.
        // Mark as interrupted so run_chat_stream sets the right final state.
        tasks.mark_interrupted(conversation_id);

        if let Err(e) = module.interrupt(conversation_id).await {
            tracing::warn!(conversation_id, error = %e, "graceful interrupt failed, falling back to abort");
            tasks.abort(conversation_id);
            store
                .update_conversation_state(
                    conversation_id,
                    ConversationState::Inactive,
                    Some(InactiveReason::Interrupted),
                )
                .map_err(|e| e.to_string())?;
            bus.send(BusEvent::ConversationState {
                conversation_id,
                state: ConversationState::Inactive,
                reason: Some(InactiveReason::Interrupted),
            });
        } else {
            tracing::info!(conversation_id, "graceful interrupt signal sent");
        }
    } else {
        // No graceful interrupt — hard abort and set state immediately
        store
            .update_conversation_state(
                conversation_id,
                ConversationState::Inactive,
                Some(InactiveReason::Interrupted),
            )
            .map_err(|e| e.to_string())?;
        bus.send(BusEvent::ConversationState {
            conversation_id,
            state: ConversationState::Inactive,
            reason: Some(InactiveReason::Interrupted),
        });
        if tasks.abort(conversation_id) {
            tracing::info!(conversation_id, "conversation interrupted (hard abort)");
        }
    }

    Ok(())
}

#[tauri::command]
fn unlatch_conversation(
    conversation_id: i64,
    store: tauri::State<'_, Store>,
    bus: tauri::State<'_, EventBus>,
) -> Result<(), String> {
    let conv = store
        .find_conversation(conversation_id)
        .map_err(|e| e.to_string())?
        .ok_or("conversation not found")?;

    if conv.state == ConversationState::Inactive && conv.inactive_reason == Some(InactiveReason::Latch) {
        store
            .update_conversation_state(
                conversation_id,
                ConversationState::Inactive,
                Some(InactiveReason::Stop),
            )
            .map_err(|e| e.to_string())?;

        bus.send(BusEvent::ConversationState {
            conversation_id,
            state: ConversationState::Inactive,
            reason: Some(InactiveReason::Stop),
        });
    }

    Ok(())
}

#[tauri::command]
fn unlatch_all(store: tauri::State<'_, Store>) -> Result<u64, String> {
    let conn_result = store.with_conn(|conn| {
        let count = conn.execute(
            "UPDATE conversations SET inactive_reason = 'stop'
             WHERE state = 'inactive' AND inactive_reason = 'latch'",
            [],
        )?;
        Ok(count as u64)
    });
    conn_result.map_err(|e| e.to_string())
}

// --- Git commands ---

#[tauri::command]
fn list_branches(project_path: String) -> Result<Vec<String>, String> {
    let repo = git2::Repository::open(&project_path).map_err(|e| e.to_string())?;
    let mut branches = Vec::new();
    for branch in repo
        .branches(Some(git2::BranchType::Local))
        .map_err(|e| e.to_string())?
    {
        let (branch, _) = branch.map_err(|e| e.to_string())?;
        if let Some(name) = branch.name().map_err(|e| e.to_string())? {
            branches.push(name.to_string());
        }
    }
    branches.sort();
    Ok(branches)
}

fn build_registry() -> ProviderRegistry {
    let mut registry = ProviderRegistry::new();
    registry.register(Box::new(llm::anthropic::AnthropicModule));
    registry.register(Box::new(llm::openai::OpenAiModule));
    registry.register(Box::new(llm::openai::OpenRouterModule));
    registry.register(Box::new(llm::claude_code::ClaudeCodeModule::new()));
    registry
}

pub fn run() {
    fmt()
        .with_env_filter(EnvFilter::from_default_env())
        .json()
        .init();

    let mut builder = tauri::Builder::default();

    #[cfg(desktop)]
    {
        builder = builder.plugin(tauri_plugin_single_instance::init(|_app, _args, _cwd| {}));
    }

    builder
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            platform::ensure_directories(app)?;

            let config_dir = platform::current().config_dir();
            let db_path = platform::current().data_dir().join("ronna.db");

            tracing::info!(db = %db_path.display(), "opening database");

            let store =
                Store::open(&db_path, &config_dir).expect("failed to open database");

            // Initialize provider registry and create per-provider tables
            let registry = build_registry();
            store.with_conn(|conn| {
                registry.initialize_all(conn)?;
                Ok(())
            }).expect("failed to initialize provider storage");

            // §7: Latch any conversations that were active at last shutdown
            let latched = store.latch_active_conversations()
                .expect("failed to latch active conversations");
            if latched > 0 {
                tracing::info!(latched, "latched previously active conversations");
            }

            let manager = SessionManager::load(&store);

            app.manage(store);
            app.manage(registry);
            app.manage(manager);
            app.manage(ConversationTasks::new());
            app.manage(EventBus::new());

            // Run async startup init (e.g., nix build for nix_flake providers)
            // in the background so the window appears immediately.
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let store = handle.state::<Store>();
                let registry = handle.state::<ProviderRegistry>();
                registry.startup_init_all(&store).await;
            });

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            show_window_controls,
            probe_provider,
            list_provider_instances,
            get_provider_config,
            save_provider_instance,
            delete_provider_instance,
            list_models,
            list_all_models,
            provider_preflight,
            recent_models,
            frequent_models,
            list_projects,
            add_project,
            untrack_project,
            create_session,
            start_session,
            list_sessions,
            destroy_session,
            list_profiles,
            list_branches,
            create_conversation,
            list_conversations,
            delete_conversation,
            list_messages,
            find_message,
            promote_draft,
            append_user_message,
            save_draft,
            load_draft,
            fork_conversation,
            unlink_conversation,
            list_branch_points,
            interrupt_conversation,
            unlatch_conversation,
            unlatch_all,
            subscribe_event_bus,
            log_frontend,
        ])
        .run(tauri::generate_context!())
        .expect("failed to run Ronna Lightspeed");
}
