// !! This file is thin setup glue — module declarations, Tauri builder,
// !! state wiring, and command registration. Do NOT add new logic, structs,
// !! or functions here. New functionality belongs in a dedicated module.

pub mod actions;
pub mod agency;
pub mod agent;
pub mod chat;
pub mod context;
pub mod deferred;
pub mod lattice;
pub mod llm;
pub mod project;
pub mod reactivity;
pub mod runtime;
pub mod sandbox;
pub mod search;
pub mod session;
pub mod skills;
pub mod store;
pub mod file_store;
pub mod http;
pub mod ingestion;
pub mod metadata;
pub mod tools;
pub mod turns;
pub mod worktree;
mod platform;

use chat::{
    Block, BranchPoint, Conversation, DraftBlock,
    InputBlock, ModelEntry,
};
use deferred::Deferred;
use llm::ProviderRegistry;
use platform::Platform;
use project::tracked::TrackedProject;
use session::manager::SessionManager;
use session::types::SessionInfo;
use store::{ProviderInstance, Store};
use tauri::Manager;
use turns::EventBus;
use tracing_subscriber::{fmt, EnvFilter};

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
    registry: tauri::State<'_, Deferred<ProviderRegistry>>,
) -> Result<serde_json::Value, String> {
    let registry = registry.get().await;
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
async fn list_provider_instances(
    store: tauri::State<'_, Store>,
    registry: tauri::State<'_, Deferred<ProviderRegistry>>,
) -> Result<Vec<ProviderInstanceRow>, String> {
    let registry = registry.get().await;
    let instances = store.list_provider_instances().await.map_err(|e| e.to_string())?;

    let mut rows = Vec::new();
    for inst in instances {
        let subtitle = match registry.get(&inst.provider_type) {
            Some(m) => m.summary(inst.id.clone()).await.ok().flatten(),
            None => None,
        };
        rows.push(ProviderInstanceRow {
            instance: inst,
            subtitle,
        });
    }

    Ok(rows)
}

#[tauri::command]
async fn get_provider_config(
    provider_id: String,
    store: tauri::State<'_, Store>,
    registry: tauri::State<'_, Deferred<ProviderRegistry>>,
) -> Result<serde_json::Value, String> {
    let registry = registry.get().await;
    let instance = store
        .find_provider_instance(provider_id.clone())
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("provider {provider_id} not found"))?;

    let module = registry
        .get(&instance.provider_type)
        .ok_or_else(|| format!("unknown provider type: {}", instance.provider_type))?;

    let config = module.get_config(provider_id).await
        .map_err(|e| e.to_string())?;
    config.ok_or_else(|| "provider config not found".to_string())
}

#[tauri::command]
async fn save_provider_config(
    provider_id: String,
    config: serde_json::Value,
    store: tauri::State<'_, Store>,
    registry: tauri::State<'_, Deferred<ProviderRegistry>>,
) -> Result<(), String> {
    let registry = registry.get().await;
    let instance = store
        .find_provider_instance(provider_id.clone())
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("provider {provider_id} not found"))?;

    let module = registry
        .get(&instance.provider_type)
        .ok_or_else(|| format!("unknown provider type: {}", instance.provider_type))?;

    module.save_config(provider_id, config).await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn save_provider_instance(
    id: String,
    type_id: String,
    name: String,
    config: serde_json::Value,
    store: tauri::State<'_, Store>,
    registry: tauri::State<'_, Deferred<ProviderRegistry>>,
    bus: tauri::State<'_, std::sync::Arc<turns::EventBus>>,
) -> Result<(), String> {
    let registry = registry.get().await;
    let module = registry
        .get(&type_id)
        .ok_or_else(|| format!("unknown provider type: {type_id}"))?;

    store
        .save_provider_instance(ProviderInstance {
            id: id.clone(),
            provider_type: type_id,
            name,
        })
        .await
        .map_err(|e| e.to_string())?;

    module.save_config(id, config).await
        .map_err(|e| e.to_string())?;

    bus.send(chat::BusEvent::ProvidersChanged {});
    Ok(())
}

#[tauri::command]
async fn delete_provider_instance(
    provider_id: String,
    store: tauri::State<'_, Store>,
    registry: tauri::State<'_, Deferred<ProviderRegistry>>,
    bus: tauri::State<'_, std::sync::Arc<turns::EventBus>>,
) -> Result<(), String> {
    let registry = registry.get().await;
    let instance = store
        .find_provider_instance(provider_id.clone())
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("provider {provider_id} not found"))?;

    if let Some(module) = registry.get(&instance.provider_type) {
        let _ = module.delete_config(provider_id.clone()).await;
    }

    store
        .delete_provider_instance(provider_id)
        .await
        .map_err(|e| e.to_string())?;

    bus.send(chat::BusEvent::ProvidersChanged {});
    Ok(())
}

#[tauri::command]
async fn list_models(
    provider_id: String,
    store: tauri::State<'_, Store>,
    registry: tauri::State<'_, Deferred<ProviderRegistry>>,
) -> Result<Vec<llm::types::ModelInfo>, String> {
    let registry = registry.get().await;
    let instance = store
        .find_provider_instance(provider_id.clone())
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("provider {provider_id} not found"))?;

    let module = registry
        .get(&instance.provider_type)
        .ok_or_else(|| format!("unknown provider type: {}", instance.provider_type))?;

    let config = module.get_config(provider_id.clone()).await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("provider {provider_id} config not found"))?;

    module.list_models(config).await.map_err(|e| {
        tracing::warn!(provider_id, error = %e, "list_models failed");
        e.to_string()
    })
}

#[tauri::command]
async fn list_all_models(
    store: tauri::State<'_, Store>,
    registry: tauri::State<'_, Deferred<ProviderRegistry>>,
) -> Result<Vec<ModelEntry>, String> {
    let registry = registry.get().await;
    let instances = store.list_provider_instances().await.map_err(|e| e.to_string())?;

    let mut all_models = Vec::new();

    for inst in &instances {
        let module = match registry.get(&inst.provider_type) {
            Some(m) => m,
            None => continue,
        };

        let config = match module.get_config(inst.id.clone()).await {
            Ok(Some(c)) => c,
            _ => continue,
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
                        reasoning: m.reasoning,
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
    registry: tauri::State<'_, Deferred<ProviderRegistry>>,
) -> Result<(), String> {
    let registry = registry.get().await;
    let instance = store
        .find_provider_instance(provider_id.clone())
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("provider {provider_id} not found"))?;

    let module = registry
        .get(&instance.provider_type)
        .ok_or_else(|| format!("unknown provider type: {}", instance.provider_type))?;

    let config = module.get_config(provider_id.clone()).await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("provider {provider_id} config not found"))?;

    let channel = on_progress.clone();
    let progress: Box<dyn Fn(String) + Send + Sync> = Box::new(move |msg| {
        let _ = channel.send(msg);
    });

    let updated_config = module
        .preflight(config, progress)
        .await
        .map_err(|e| e.to_string())?;

    module.save_config(provider_id, updated_config).await
        .map_err(|e| e.to_string())?;

    Ok(())
}

#[tauri::command]
async fn start_provider_auth(
    provider_type: String,
    config: serde_json::Value,
    registry: tauri::State<'_, Deferred<ProviderRegistry>>,
) -> Result<serde_json::Value, String> {
    let registry = registry.get().await;
    let module = registry
        .get(&provider_type)
        .ok_or_else(|| format!("unknown provider type: {}", provider_type))?;

    module.auth_start(config).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn poll_provider_auth(
    provider_type: String,
    config: serde_json::Value,
    poll_data: serde_json::Value,
    registry: tauri::State<'_, Deferred<ProviderRegistry>>,
) -> Result<serde_json::Value, String> {
    let registry = registry.get().await;
    let module = registry
        .get(&provider_type)
        .ok_or_else(|| format!("unknown provider type: {}", provider_type))?;

    module.auth_poll(config, poll_data).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn get_model_selector_action(
    provider_id: String,
    store: tauri::State<'_, Store>,
    registry: tauri::State<'_, Deferred<ProviderRegistry>>,
) -> Result<Option<llm::provider_module::ModelSelectorAction>, String> {
    let registry = registry.get().await;
    let instance = store
        .find_provider_instance(provider_id.clone())
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("provider {} not found", provider_id))?;

    let module = registry
        .get(&instance.provider_type)
        .ok_or_else(|| format!("unknown provider type: {}", instance.provider_type))?;

    module.model_selector_action(provider_id).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn on_model_selector_action_clicked(
    provider_id: String,
    store: tauri::State<'_, Store>,
    registry: tauri::State<'_, Deferred<ProviderRegistry>>,
) -> Result<Option<serde_json::Value>, String> {
    let registry = registry.get().await;
    let instance = store
        .find_provider_instance(provider_id.clone())
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("provider {} not found", provider_id))?;

    let module = registry
        .get(&instance.provider_type)
        .ok_or_else(|| format!("unknown provider type: {}", instance.provider_type))?;

    module.on_model_selector_action_clicked(provider_id).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn recent_models(
    limit: usize,
    store: tauri::State<'_, Store>,
) -> Result<Vec<ModelEntry>, String> {
    store.recent_models(limit).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn frequent_models(
    limit: usize,
    exclude_ids: Vec<i64>,
    store: tauri::State<'_, Store>,
) -> Result<Vec<ModelEntry>, String> {
    store.frequent_models(limit, exclude_ids).await.map_err(|e| e.to_string())
}

// --- Search provider commands ---

#[derive(serde::Serialize)]
struct SearchProviderEntry {
    key: String,
    display_name: String,
    provider_type: String,
    /// True for dedicated providers (Serper, LangSearch).
    /// False for virtual providers surfaced by model provider instances.
    dedicated: bool,
    requires_config: bool,
}

#[tauri::command]
async fn list_search_providers(
    search_registry: tauri::State<'_, Deferred<search::SearchRegistry>>,
) -> Result<Vec<SearchProviderEntry>, String> {
    let registry = search_registry.get().await;
    Ok(registry
        .list()
        .into_iter()
        .map(|p| SearchProviderEntry {
            key: p.provider_key(),
            display_name: p.display_name().to_string(),
            provider_type: p.provider_key().split(':').next().unwrap_or("").to_string(),
            dedicated: p.requires_config(),
            requires_config: p.requires_config(),
        })
        .collect())
}

#[tauri::command]
async fn list_search_provider_configs(
    store: tauri::State<'_, Store>,
) -> Result<Vec<search::store::SearchProviderRow>, String> {
    let search_store = search::store::SearchStore::new(store.tx())
        .await
        .map_err(|e| e.to_string())?;
    search_store.list().await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn save_search_provider(
    id: String,
    provider_type: String,
    name: String,
    api_key: Option<String>,
    store: tauri::State<'_, Store>,
    bus: tauri::State<'_, std::sync::Arc<turns::EventBus>>,
) -> Result<(), String> {
    let search_store = search::store::SearchStore::new(store.tx())
        .await
        .map_err(|e| e.to_string())?;

    search_store
        .save(search::store::SearchProviderRow {
            id,
            provider_type,
            name,
            api_key,
        })
        .await
        .map_err(|e| e.to_string())?;

    bus.send(chat::BusEvent::SearchProvidersChanged {});
    Ok(())
}

#[tauri::command]
async fn delete_search_provider(
    id: String,
    store: tauri::State<'_, Store>,
    bus: tauri::State<'_, std::sync::Arc<turns::EventBus>>,
) -> Result<(), String> {
    let search_store = search::store::SearchStore::new(store.tx())
        .await
        .map_err(|e| e.to_string())?;

    search_store.delete(id).await.map_err(|e| e.to_string())?;

    bus.send(chat::BusEvent::SearchProvidersChanged {});
    Ok(())
}

#[tauri::command]
async fn search_web(
    provider_key: String,
    query: String,
    max_results: Option<usize>,
    search_registry: tauri::State<'_, Deferred<search::SearchRegistry>>,
) -> Result<Vec<search::SearchResult>, String> {
    let registry = search_registry.get().await;
    registry
        .search(
            &provider_key,
            search::SearchQuery {
                text: query,
                max_results,
            },
        )
        .await
        .map_err(|e| e.to_string())
}

// --- Project commands ---

#[tauri::command]
async fn list_projects(store: tauri::State<'_, Store>) -> Result<Vec<TrackedProject>, String> {
    store.list_projects().await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn add_project(project: TrackedProject, store: tauri::State<'_, Store>) -> Result<(), String> {
    store.add_project(project).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn untrack_project(project_id: String, store: tauri::State<'_, Store>) -> Result<(), String> {
    store.untrack_project(project_id).await.map_err(|e| e.to_string())
}

// --- Session commands ---

#[tauri::command]
async fn create_session(
    project_path: String,
    store: tauri::State<'_, Store>,
    manager: tauri::State<'_, Deferred<SessionManager>>,
) -> Result<String, String> {
    let manager = manager.get().await;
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
    session_id: String,
    profile_id: String,
    branch: Option<String>,
    store: tauri::State<'_, Store>,
    manager: tauri::State<'_, Deferred<SessionManager>>,
) -> Result<(), String> {
    let manager = manager.get().await;
    let uuid = uuid::Uuid::parse_str(&session_id).map_err(|e| e.to_string())?;
    let id = session::types::SessionId(uuid);

    manager
        .start_session(&id, &profile_id, branch, &store)
        .await
}

#[tauri::command]
async fn list_sessions(
    manager: tauri::State<'_, Deferred<SessionManager>>,
) -> Result<Vec<SessionInfo>, String> {
    let manager = manager.get().await;
    Ok(manager.list().await)
}

#[tauri::command]
async fn destroy_session(
    session_id: String,
    store: tauri::State<'_, Store>,
    manager: tauri::State<'_, Deferred<SessionManager>>,
) -> Result<(), String> {
    let manager = manager.get().await;
    let uuid = uuid::Uuid::parse_str(&session_id).map_err(|e| e.to_string())?;
    let id = session::types::SessionId(uuid);
    manager.destroy(&id, &store).await?;
    Ok(())
}

// --- Chat commands ---

#[tauri::command]
async fn set_conversation_search_provider(
    conversation_id: i64,
    key: Option<String>,
    store: tauri::State<'_, Store>,
) -> Result<(), String> {
    store
        .set_conversation_search_provider(conversation_id, key)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn set_conversation_reasoning(
    conversation_id: i64,
    reasoning: Option<String>,
    store: tauri::State<'_, Store>,
) -> Result<(), String> {
    store
        .set_conversation_reasoning(conversation_id, reasoning)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn create_conversation(
    provider_id: String,
    external_id: String,
    display_name: String,
    vendor: String,
    store: tauri::State<'_, Store>,
    bus: tauri::State<'_, std::sync::Arc<turns::EventBus>>,
) -> Result<i64, String> {
    let id = store
        .create_conversation(provider_id, external_id, display_name, vendor)
        .await
        .map_err(|e| e.to_string())?;

    store
        .insert_system_prompt(id, chat::SYSTEM_PROMPT.into())
        .await
        .map_err(|e| e.to_string())?;

    bus.send(chat::BusEvent::ConversationCreated { conversation_id: id });
    Ok(id)
}

#[tauri::command]
async fn list_conversations(store: tauri::State<'_, Store>) -> Result<Vec<Conversation>, String> {
    store.list_conversations().await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn delete_conversation(
    conversation_id: i64,
    store: tauri::State<'_, Store>,
) -> Result<(), String> {
    store
        .delete_conversation(conversation_id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn list_blocks(
    conversation_id: i64,
    store: tauri::State<'_, Store>,
) -> Result<Vec<Block>, String> {
    store
        .list_blocks(conversation_id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn render_conversation(
    conversation_id: i64,
    store: tauri::State<'_, Store>,
) -> Result<String, String> {
    let blocks = store.list_blocks(conversation_id).await.map_err(|e| e.to_string())?;
    Ok(llm::render::render_conversation(&blocks))
}

#[tauri::command]
async fn find_block(
    block_id: i64,
    store: tauri::State<'_, Store>,
) -> Result<Option<Block>, String> {
    store
        .find_block(block_id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn fork_conversation(
    conversation_id: i64,
    block_id: i64,
    provider_id: Option<String>,
    external_id: Option<String>,
    display_name: Option<String>,
    vendor: Option<String>,
    search_provider_key: Option<String>,
    reasoning: Option<String>,
    store: tauri::State<'_, Store>,
    bus: tauri::State<'_, std::sync::Arc<turns::EventBus>>,
) -> Result<(), String> {
    let fork_id = store
        .fork_conversation(
            conversation_id,
            block_id,
            provider_id,
            external_id,
            display_name,
            vendor,
            search_provider_key,
            reasoning,
        )
        .await
        .map_err(|e| e.to_string())?;

    bus.send(chat::BusEvent::ConversationCreated { conversation_id: fork_id });
    // Forks are born with blocks already in the DB; unlatch so the scheduler's
    // ratchet can drive the fork's tail and start streaming.
    bus.send(chat::BusEvent::UnlatchRequested { conversation_id: fork_id });
    Ok(())
}

#[tauri::command]
async fn unlink_conversation(
    conversation_id: i64,
    store: tauri::State<'_, Store>,
) -> Result<(), String> {
    store
        .unlink_conversation(conversation_id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn list_branch_points(
    conversation_id: i64,
    store: tauri::State<'_, Store>,
) -> Result<Vec<BranchPoint>, String> {
    store
        .branch_points(conversation_id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn save_draft(
    conversation_id: i64,
    blocks: Vec<InputBlock>,
    store: tauri::State<'_, Store>,
) -> Result<(), String> {
    store
        .save_draft(conversation_id, blocks)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn load_draft(
    conversation_id: i64,
    store: tauri::State<'_, Store>,
) -> Result<Vec<DraftBlock>, String> {
    store
        .load_draft(conversation_id)
        .await
        .map_err(|e| e.to_string())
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
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_|
        EnvFilter::new("info,lopdf=warn,reqwest=warn,hyper=warn,hyper_util=warn")
    );
    fmt()
        .with_env_filter(filter)
        .json()
        .init();

    let mut builder = tauri::Builder::default();

    #[cfg(desktop)]
    {
        builder = builder.plugin(tauri_plugin_single_instance::init(|_app, _args, _cwd| {}));
    }

    builder
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_shell::init())
        .setup(|app| {
            platform::ensure_directories(app)?;

            let config_dir = platform::current().config_dir();
            let db_path = platform::current().data_dir().join("ronna.db");

            tracing::info!(db = %db_path.display(), "opening database");

            let store =
                Store::open(&db_path, &config_dir).expect("failed to open database");

            let bus = std::sync::Arc::new(EventBus::new());

            let tool_registry = tools::ToolRegistry::with_builtins();
            let (mcp_server, mcp_listener) = runtime::mcp::McpServer::bind(
                tool_registry.definitions(),
                store.clone(),
                bus.clone(),
            ).expect("failed to bind MCP server");

            let deferred_registry = Deferred::<ProviderRegistry>::new();
            let deferred_manager = Deferred::<SessionManager>::new();
            let deferred_search = Deferred::<search::SearchRegistry>::new();
            let deferred_file_store = Deferred::<std::sync::Arc<file_store::FileStore>>::new();

            let registry_handle = deferred_registry.handle();
            let manager_handle = deferred_manager.handle();
            let search_handle = deferred_search.handle();
            let file_store_handle = deferred_file_store.handle();

            app.manage(store);
            app.manage(deferred_registry);
            app.manage(deferred_manager);
            app.manage(deferred_search);
            app.manage(deferred_file_store);
            app.manage(bus.clone());
            app.manage(tool_registry);
            app.manage(mcp_server.clone());

            mcp_server.spawn(mcp_listener);
            turns::spawn_reactor(app.handle().clone());

            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let store = handle.state::<Store>();
                let tx = store.tx();
                let mcp = handle.state::<std::sync::Arc<runtime::mcp::McpServer>>();

                tracing::info!("deferred init: building registry");
                let registry = llm::build_registry((*mcp).clone(), tx, handle.clone()).await;
                tracing::info!("deferred init: registry built");

                let manager = SessionManager::load(&store).await;
                tracing::info!("deferred init: session manager loaded");

                // Build search registry from saved configs + virtual providers
                let search_reg = search::SearchRegistry::new();

                // Dedicated providers from store
                if let Ok(search_store) = search::store::SearchStore::new(store.tx()).await {
                    if let Ok(rows) = search_store.list().await {
                        for row in rows {
                            if let Some(ref key) = row.api_key {
                                match row.provider_type.as_str() {
                                    "serper" => {
                                        search_reg.register_dedicated(
                                            search::serper::SerperProvider::new(&row.id, key.clone()),
                                        );
                                    }
                                    "langsearch" => {
                                        search_reg.register_dedicated(
                                            search::langsearch::LangSearchProvider::new(&row.id, key.clone()),
                                        );
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                }

                // Virtual providers from model provider instances
                let mut virtual_providers = Vec::new();
                if let Ok(instances) = store.list_provider_instances().await {
                    for inst in &instances {
                        if let Some(module) = registry.get(&inst.provider_type) {
                            if let Ok(Some(config)) = module.get_config(inst.id.clone()).await {
                                if let Some(sp) = module.search_provider(&inst.id, &config) {
                                    tracing::info!(
                                        provider = %inst.name,
                                        key = %sp.provider_key(),
                                        "registered virtual search provider"
                                    );
                                    virtual_providers.push(sp);
                                }
                            }
                        }
                    }
                }
                search_reg.refresh_virtual(virtual_providers);

                tracing::info!("deferred init: search registry built");

                let data_dir = platform::current().data_dir();
                let fs = file_store::FileStore::new(store.inner().clone(), &data_dir, http::client())
                    .expect("failed to create file store");

                registry_handle.set(registry);
                manager_handle.set(manager);
                search_handle.set(search_reg);
                file_store_handle.set(std::sync::Arc::new(fs));
                tracing::info!("deferred init: state published");

                let registry = handle.state::<Deferred<ProviderRegistry>>();
                registry.get().await.startup_init_all(&store).await;
                tracing::info!("deferred init: startup_init_all done");
            });

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            show_window_controls,
            probe_provider,
            list_provider_instances,
            get_provider_config,
            save_provider_config,
            save_provider_instance,
            delete_provider_instance,
            list_models,
            list_all_models,
            provider_preflight,
            recent_models,
            frequent_models,
            list_search_providers,
            list_search_provider_configs,
            save_search_provider,
            delete_search_provider,
            search_web,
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
            set_conversation_search_provider,
            set_conversation_reasoning,
            list_blocks,
            render_conversation,
            find_block,
            turns::promote_draft,
            turns::append_user_message,
            turns::fork_and_send,
            save_draft,
            load_draft,
            fork_conversation,
            unlink_conversation,
            list_branch_points,
            turns::interrupt_conversation,
            turns::submit_approval_decision,
            turns::unlatch_conversation,
            turns::unlatch_all,
            turns::subscribe_event_bus,
            log_frontend,
            start_provider_auth,
            poll_provider_auth,
            get_model_selector_action,
            on_model_selector_action_clicked,
        ])
        .run(tauri::generate_context!())
        .expect("failed to run Ronna Lightspeed");
}
