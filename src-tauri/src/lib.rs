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

use futures::StreamExt;

use chat::{BranchPoint, ChatMessage, Conversation, ModelEntry};
use llm::ProviderRegistry;
use platform::Platform;
use project::tracked::TrackedProject;
use session::manager::SessionManager;
use session::types::SessionInfo;
use store::{ProviderInstance, Store};
use tauri::{Emitter, Manager};
use tracing_subscriber::{fmt, EnvFilter};

const EVENT_AGENT_STATUS: &str = "agent-status";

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

    module.list_models(config).await.map_err(|e| e.to_string())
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
    let progress: Box<dyn Fn(String) + Send> = Box::new(move |msg| {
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
async fn send_chat_message(
    app: tauri::AppHandle,
    conversation_id: i64,
    content: String,
    on_delta: tauri::ipc::Channel<serde_json::Value>,
    store: tauri::State<'_, Store>,
) -> Result<i64, String> {
    tracing::info!(conversation_id, content_len = content.len(), "chat message received");

    // Persist user message immediately — survives any frontend disruption
    let user_msg_id = store
        .insert_message(conversation_id, "user", &content)
        .map_err(|e| e.to_string())?;
    tracing::debug!(conversation_id, user_msg_id, "user message persisted");

    // Push the persisted message to the frontend via channel
    match store.find_message(user_msg_id) {
        Ok(Some(msg)) => {
            let _ = on_delta.send(serde_json::json!({
                "conversation_id": conversation_id,
                "message": msg,
            }));
        }
        Ok(None) => tracing::error!(conversation_id, user_msg_id, "find_message returned None after insert"),
        Err(e) => tracing::error!(conversation_id, user_msg_id, error = %e, "find_message failed after insert"),
    }

    // Auto-title from first message
    if store.message_count(conversation_id).unwrap_or(1) == 1 {
        let title: String = content.chars().take(60).collect();
        let trimmed = title.trim();
        let _ = store.update_conversation_title(conversation_id, trimmed);
        let _ = on_delta.send(serde_json::json!({
            "conversation_id": conversation_id,
            "title": trimmed,
        }));
    }

    // Return immediately. The entire stream lifecycle (provider resolution,
    // connection setup, event consumption, response persistence) runs in a
    // background task, fully decoupled from the IPC call.
    tokio::spawn(run_chat_stream(app, conversation_id, on_delta));

    Ok(user_msg_id)
}

/// Error-handling wrapper for the background stream task.
async fn run_chat_stream(
    app: tauri::AppHandle,
    conversation_id: i64,
    on_delta: tauri::ipc::Channel<serde_json::Value>,
) {
    tracing::debug!(conversation_id, "stream task started");
    if let Err(e) = run_chat_stream_inner(&app, conversation_id, &on_delta).await {
        tracing::error!(conversation_id, error = %e, "stream task failed");
        let _ = on_delta.send(serde_json::json!({
            "conversation_id": conversation_id,
            "error": e,
        }));
    }
}

/// Resolves the provider, sets up the stream, consumes events, and persists
/// the assistant response. Runs independently of the frontend.
async fn run_chat_stream_inner(
    app: &tauri::AppHandle,
    conversation_id: i64,
    on_delta: &tauri::ipc::Channel<serde_json::Value>,
) -> Result<(), String> {
    let store = app.state::<Store>();
    let registry = app.state::<ProviderRegistry>();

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

    let db_messages = store
        .list_messages(conversation_id)
        .map_err(|e| e.to_string())?;

    let mut llm_messages: Vec<llm::types::Message> = Vec::with_capacity(db_messages.len() + 1);

    llm_messages.push(llm::types::Message {
        role: llm::types::Role::System,
        content: llm::types::MessageContent::Text(SYSTEM_PROMPT.into()),
    });

    llm_messages.extend(db_messages.iter().map(|m| llm::types::Message {
        role: match m.role.as_str() {
            "system" => llm::types::Role::System,
            "assistant" => llm::types::Role::Assistant,
            _ => llm::types::Role::User,
        },
        content: llm::types::MessageContent::Text(m.content.clone()),
    }));

    tracing::debug!(conversation_id, msg_count = db_messages.len(), "stream: invoking provider");

    // Signal the frontend that we're setting up the connection
    let _ = on_delta.send(serde_json::json!({
        "conversation_id": conversation_id,
        "status": "waiting",
    }));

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

    // Consume the event stream
    let mut events = stream_output.events;
    let mut full_text = String::new();
    let mut final_usage = None;

    while let Some(event) = events.next().await {
        match event {
            Ok(llm::types::StreamEvent::Connected) => {}
            Ok(llm::types::StreamEvent::TextDelta { text }) => {
                full_text.push_str(&text);
                let _ = on_delta.send(serde_json::json!({
                    "conversation_id": conversation_id,
                    "text": text,
                }));
            }
            Ok(llm::types::StreamEvent::MessageEnd { usage, .. }) => {
                final_usage = Some(usage);
            }
            Err(e) => {
                tracing::warn!(error = %e, conversation_id, "chat stream error");
                let _ = on_delta.send(serde_json::json!({
                    "conversation_id": conversation_id,
                    "error": e.to_string(),
                }));
                break;
            }
            _ => {}
        }
    }

    // Persist assistant message — happens regardless of frontend state
    tracing::info!(conversation_id, response_len = full_text.len(), "stream consumption complete");
    persist_response(app, conversation_id, &full_text, on_delta);

    let _ = on_delta.send(serde_json::json!({
        "conversation_id": conversation_id,
        "done": true,
        "usage": final_usage.map(|u| serde_json::json!({
            "input_tokens": u.input_tokens,
            "output_tokens": u.output_tokens,
        })),
    }));

    Ok(())
}

fn persist_response(
    app: &tauri::AppHandle,
    conversation_id: i64,
    text: &str,
    on_delta: &tauri::ipc::Channel<serde_json::Value>,
) {
    if text.is_empty() {
        return;
    }
    let store = app.state::<Store>();
    match store.insert_message(conversation_id, "assistant", text) {
        Ok(msg_id) => {
            tracing::info!(conversation_id, len = text.len(), "chat response stored");
            if let Ok(Some(msg)) = store.find_message(msg_id) {
                let _ = on_delta.send(serde_json::json!({
                    "conversation_id": conversation_id,
                    "message": msg,
                }));
            }
        }
        Err(e) => tracing::error!(conversation_id, error = %e, "failed to store chat response"),
    }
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
    registry.register(Box::new(llm::claude_code::ClaudeCodeModule));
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

            let manager = SessionManager::load(&store);

            app.manage(store);
            app.manage(registry);
            app.manage(manager);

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
            send_chat_message,
            fork_conversation,
            unlink_conversation,
            list_branch_points,
            log_frontend,
        ])
        .run(tauri::generate_context!())
        .expect("failed to run Ronna Lightspeed");
}
