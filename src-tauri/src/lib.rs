// !! This file is thin setup glue — module declarations, Tauri builder,
// !! state wiring, and command registration. Do NOT add new logic, structs,
// !! or functions here. New functionality belongs in a dedicated module.

pub mod actions;
pub mod agent;
pub mod chat;
pub mod context;
pub mod lattice;
pub mod llm;
pub mod project;
pub mod runtime;
pub mod sandbox;
pub mod session;
pub mod skills;
pub mod store;
pub mod turns;
pub mod worktree;
mod platform;

use chat::{
    BranchPoint, ChatMessage, Conversation, DraftBlock,
    InputBlock, ModelEntry,
};
use llm::ProviderRegistry;
use platform::Platform;
use project::tracked::TrackedProject;
use session::manager::SessionManager;
use session::types::SessionInfo;
use runtime::pool::RuntimePool;
use store::{ProviderInstance, Store};
use tauri::{Emitter, Manager};
use turns::{ConversationTasks, EventBus};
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

// --- Runtime commands ---

#[derive(serde::Serialize)]
struct CodeExecResult {
    ok: bool,
    value: serde_json::Value,
    error: Option<String>,
    console: Vec<serde_json::Value>,
}

#[tauri::command]
async fn execute_agent_code(
    conversation_id: i64,
    code: String,
    worktree: String,
    cer: tauri::State<'_, runtime::CodeExecutionRuntime>,
) -> Result<CodeExecResult, String> {
    let worktree_path = std::path::PathBuf::from(&worktree);

    let exec = cer.execute(conversation_id, &code, &worktree_path)
        .await
        .map_err(|e| e.to_string())?;

    Ok(CodeExecResult {
        ok: exec.ok,
        value: exec.value,
        error: exec.error,
        console: vec![],
    })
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

fn build_registry(mcp: std::sync::Arc<runtime::mcp::McpServer>) -> ProviderRegistry {
    let mut registry = ProviderRegistry::new();
    registry.register(Box::new(llm::anthropic::AnthropicModule));
    registry.register(Box::new(llm::openai::OpenAiModule));
    registry.register(Box::new(llm::openai::OpenRouterModule));
    registry.register(Box::new(llm::claude_code::ClaudeCodeModule::new(mcp)));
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

            // §7: Latch any conversations that were active at last shutdown
            let latched = store.latch_active_conversations()
                .expect("failed to latch active conversations");
            if latched > 0 {
                tracing::info!(latched, "latched previously active conversations");
            }

            let manager = SessionManager::load(&store);

            let runtime_pool = RuntimePool::new(runtime::harness_path(app.handle()));
            let cer = runtime::CodeExecutionRuntime::new(runtime_pool, store.clone());

            let (mcp_server, mcp_listener) = runtime::mcp::McpServer::bind()
                .expect("failed to bind MCP server");

            let registry = build_registry(mcp_server.clone());
            store.with_conn(|conn| {
                registry.initialize_all(conn)?;
                Ok(())
            }).expect("failed to initialize provider storage");

            app.manage(store);
            app.manage(registry);
            app.manage(manager);
            app.manage(ConversationTasks::new());
            app.manage(EventBus::new());
            app.manage(cer);
            app.manage(mcp_server.clone());

            mcp_server.set_app(app.handle().clone());
            mcp_server.spawn(mcp_listener);
            turns::spawn_reactor(app.handle().clone());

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
            turns::promote_draft,
            turns::append_user_message,
            save_draft,
            load_draft,
            fork_conversation,
            unlink_conversation,
            list_branch_points,
            turns::interrupt_conversation,
            turns::unlatch_conversation,
            turns::unlatch_all,
            execute_agent_code,
            turns::subscribe_event_bus,
            log_frontend,
        ])
        .run(tauri::generate_context!())
        .expect("failed to run Ronna Lightspeed");
}
