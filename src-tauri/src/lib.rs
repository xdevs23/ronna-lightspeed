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
use llm::providers::ModelProvider;
use platform::Platform;
use project::tracked::TrackedProject;
use session::manager::SessionManager;
use session::types::SessionInfo;
use store::Store;
use tauri::{Emitter, Manager};
use tracing_subscriber::{fmt, EnvFilter};

const EVENT_AGENT_STATUS: &str = "agent-status";

#[tauri::command]
fn log_frontend(tag: String, msg: String) {
    tracing::info!(tag, msg, "frontend");
}

// --- Desktop hints ---

#[tauri::command]
fn show_window_controls() -> bool {
    !platform::wayland::compositor_supports_ssd()
}

// --- Provider commands ---

#[tauri::command]
fn list_providers(store: tauri::State<'_, Store>) -> Result<Vec<ModelProvider>, String> {
    store.list_providers().map_err(|e| e.to_string())
}

#[tauri::command]
fn save_provider(provider: ModelProvider, store: tauri::State<'_, Store>) -> Result<(), String> {
    store.save_provider(&provider).map_err(|e| e.to_string())
}

#[tauri::command]
fn delete_provider(provider_id: String, store: tauri::State<'_, Store>) -> Result<(), String> {
    store.delete_provider(&provider_id).map_err(|e| e.to_string())
}

#[tauri::command]
async fn list_models(
    provider_id: String,
    store: tauri::State<'_, Store>,
) -> Result<Vec<llm::types::ModelInfo>, String> {
    let provider_config = store
        .find_provider(&provider_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("provider {provider_id} not found"))?;
    let provider = llm::AnyProvider::from_config(&provider_config);
    provider.list_models().await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn list_all_models(
    store: tauri::State<'_, Store>,
) -> Result<Vec<ModelEntry>, String> {
    let providers = store.list_providers().map_err(|e| e.to_string())?;

    let futures: Vec<_> = providers
        .iter()
        .map(|p| {
            let provider = llm::AnyProvider::from_config(p);
            let provider_id = p.id.clone();
            let provider_name = p.name.clone();
            async move {
                match provider.list_models().await {
                    Ok(models) => models
                        .into_iter()
                        .map(|m| ModelEntry {
                            id: None,
                            external_id: m.id,
                            display_name: m.name,
                            vendor: m.vendor,
                            provider_id: provider_id.clone(),
                            provider_name: provider_name.clone(),
                        })
                        .collect::<Vec<_>>(),
                    Err(e) => {
                        tracing::warn!(
                            provider_id,
                            error = %e,
                            "failed to list models, skipping"
                        );
                        vec![]
                    }
                }
            }
        })
        .collect();

    let results = futures::future::join_all(futures).await;
    Ok(results.into_iter().flatten().collect())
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
    conversation_id: i64,
    content: String,
    on_delta: tauri::ipc::Channel<serde_json::Value>,
    store: tauri::State<'_, Store>,
) -> Result<i64, String> {
    tracing::info!(conversation_id, content_len = content.len(), "chat message received");

    // Auto-title from first user message (check before inserting)
    let is_first = store
        .message_count(conversation_id)
        .map_err(|e| e.to_string())? == 0;

    // Insert user message
    store
        .insert_message(conversation_id, "user", &content)
        .map_err(|e| e.to_string())?;

    if is_first {
        let title: String = content.chars().take(60).collect();
        let _ = store.update_conversation_title(conversation_id, title.trim());
    }

    // Load conversation config
    let conv = store
        .find_conversation(conversation_id)
        .map_err(|e| e.to_string())?
        .ok_or("conversation not found")?;

    // Resolve LLM provider
    let provider_config = store
        .find_provider(&conv.model.provider_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("provider {} not found", conv.model.provider_id))?;
    let provider = llm::AnyProvider::from_config(&provider_config);

    // Build message history
    let db_messages = store
        .list_messages(conversation_id)
        .map_err(|e| e.to_string())?;

    let llm_messages: Vec<llm::types::Message> = db_messages
        .iter()
        .map(|m| llm::types::Message {
            role: match m.role.as_str() {
                "system" => llm::types::Role::System,
                "assistant" => llm::types::Role::Assistant,
                _ => llm::types::Role::User,
            },
            content: llm::types::MessageContent::Text(m.content.clone()),
        })
        .collect();

    let request = llm::types::CompletionRequest {
        model: conv.model.external_id,
        messages: llm_messages,
        tools: vec![],
        max_tokens: 4096,
        temperature: None,
        stream: true,
    };

    // Stream returns immediately — HTTP request happens lazily on first poll
    let mut event_stream = provider
        .stream(request)
        .await
        .map_err(|e| e.to_string())?;

    // Request is built, stream is ready — transition to waiting before polling
    // (first poll sends the HTTP request and blocks until response)
    let _ = on_delta.send(serde_json::json!({
        "conversation_id": conversation_id,
        "status": "waiting",
    }));

    let mut full_text = String::new();

    while let Some(event) = event_stream.next().await {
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
                let _ = on_delta.send(serde_json::json!({
                    "conversation_id": conversation_id,
                    "done": true,
                    "usage": {
                        "input_tokens": usage.input_tokens,
                        "output_tokens": usage.output_tokens,
                    },
                }));
            }
            Err(e) => {
                tracing::warn!(error = %e, "chat stream error");
                let _ = on_delta.send(serde_json::json!({
                    "conversation_id": conversation_id,
                    "error": e.to_string(),
                }));
                break;
            }
            _ => {}
        }
    }

    // Store assistant response (even partial on error)
    let assistant_msg_id = if !full_text.is_empty() {
        tracing::info!(
            conversation_id,
            response_len = full_text.len(),
            "chat response stored"
        );
        store
            .insert_message(conversation_id, "assistant", &full_text)
            .map_err(|e| e.to_string())?
    } else {
        0
    };

    Ok(assistant_msg_id)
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

            let manager = SessionManager::load(&store);

            app.manage(store);
            app.manage(manager);

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            show_window_controls,
            list_providers,
            save_provider,
            delete_provider,
            list_models,
            list_all_models,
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
