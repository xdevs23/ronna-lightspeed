//! The operation surface — every client-callable operation as a plain async
//! function over [`AppContext`]. Both transports are thin adapters onto this
//! module: the desktop shell's `#[tauri::command]`s and the WebSocket RPC
//! dispatcher (`server::rpc`) call the SAME function per method, so there is
//! exactly one implementation of every operation (docs/client-server.md §4:
//! "these are today's Tauri commands, renamed nothing").
//!
//! Command discipline is unchanged (DECISIONS.md "IPC Command Pattern"):
//! mutations write and emit a bus notification, queries read, intents are a
//! pure `bus.send` — side effects stay reactive, never inline.

use serde::Serialize;

use crate::app_context::AppContext;
use crate::chat::{
    self, ApprovalChoice, Block, BranchPoint, Conversation, DraftBlock, InputBlock, ModelEntry,
};
use crate::llm::provider_module::ModelSelectorAction;
use crate::project::tracked::TrackedProject;
use crate::search;
use crate::session;
use crate::store::conversations::{Continuation, ModelOverride};
use crate::store::ProviderInstance;

/// Progress callback for long-running operations (provider preflight). The
/// desktop shell backs it with a Tauri IPC channel; the WS layer with
/// `ServerMessage::Progress` frames.
pub type Progress = Box<dyn Fn(String) + Send + Sync>;

// --- Client logging ---

pub fn log_frontend(tag: String, msg: String) {
    tracing::info!(tag, msg, "frontend");
}

// --- Provider operations ---

pub async fn probe_provider(
    ctx: &AppContext,
    type_id: String,
) -> Result<serde_json::Value, String> {
    let registry = ctx.registry.get().await;
    let module = registry
        .get(&type_id)
        .ok_or_else(|| format!("unknown provider type: {type_id}"))?;

    module.probe().await.map_err(|e| e.to_string())
}

#[derive(Serialize)]
pub struct ProviderInstanceRow {
    #[serde(flatten)]
    pub instance: ProviderInstance,
    pub subtitle: Option<String>,
}

pub async fn list_provider_instances(
    ctx: &AppContext,
) -> Result<Vec<ProviderInstanceRow>, String> {
    let registry = ctx.registry.get().await;
    let instances = ctx.store.list_provider_instances().await.map_err(|e| e.to_string())?;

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

pub async fn get_provider_config(
    ctx: &AppContext,
    provider_id: String,
) -> Result<serde_json::Value, String> {
    let registry = ctx.registry.get().await;
    let instance = ctx
        .store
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

pub async fn save_provider_config(
    ctx: &AppContext,
    provider_id: String,
    config: serde_json::Value,
) -> Result<(), String> {
    let registry = ctx.registry.get().await;
    let instance = ctx
        .store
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

pub async fn save_provider_instance(
    ctx: &AppContext,
    id: String,
    type_id: String,
    name: String,
    config: serde_json::Value,
) -> Result<(), String> {
    let registry = ctx.registry.get().await;
    let module = registry
        .get(&type_id)
        .ok_or_else(|| format!("unknown provider type: {type_id}"))?;

    ctx.store
        .save_provider_instance(ProviderInstance {
            id: id.clone(),
            provider_type: type_id,
            name,
        })
        .await
        .map_err(|e| e.to_string())?;

    module.save_config(id, config).await
        .map_err(|e| e.to_string())?;

    ctx.bus.send(chat::BusEvent::ProvidersChanged {});
    Ok(())
}

pub async fn delete_provider_instance(
    ctx: &AppContext,
    provider_id: String,
) -> Result<(), String> {
    let registry = ctx.registry.get().await;
    let instance = ctx
        .store
        .find_provider_instance(provider_id.clone())
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("provider {provider_id} not found"))?;

    if let Some(module) = registry.get(&instance.provider_type) {
        let _ = module.delete_config(provider_id.clone()).await;
    }

    ctx.store
        .delete_provider_instance(provider_id)
        .await
        .map_err(|e| e.to_string())?;

    ctx.bus.send(chat::BusEvent::ProvidersChanged {});
    Ok(())
}

pub async fn list_models(
    ctx: &AppContext,
    provider_id: String,
) -> Result<Vec<crate::llm::types::ModelInfo>, String> {
    let registry = ctx.registry.get().await;
    let instance = ctx
        .store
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

pub async fn list_all_models(ctx: &AppContext) -> Result<Vec<ModelEntry>, String> {
    let registry = ctx.registry.get().await;
    let instances = ctx.store.list_provider_instances().await.map_err(|e| e.to_string())?;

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

pub async fn provider_preflight(
    ctx: &AppContext,
    provider_id: String,
    progress: Progress,
) -> Result<(), String> {
    let registry = ctx.registry.get().await;
    let instance = ctx
        .store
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

    let updated_config = module
        .preflight(config, progress)
        .await
        .map_err(|e| e.to_string())?;

    module.save_config(provider_id, updated_config).await
        .map_err(|e| e.to_string())?;

    Ok(())
}

pub async fn start_provider_auth(
    ctx: &AppContext,
    provider_type: String,
    config: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let registry = ctx.registry.get().await;
    let module = registry
        .get(&provider_type)
        .ok_or_else(|| format!("unknown provider type: {}", provider_type))?;

    module.auth_start(config).await.map_err(|e| e.to_string())
}

pub async fn poll_provider_auth(
    ctx: &AppContext,
    provider_type: String,
    config: serde_json::Value,
    poll_data: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let registry = ctx.registry.get().await;
    let module = registry
        .get(&provider_type)
        .ok_or_else(|| format!("unknown provider type: {}", provider_type))?;

    module.auth_poll(config, poll_data).await.map_err(|e| e.to_string())
}

pub async fn get_model_selector_action(
    ctx: &AppContext,
    provider_id: String,
) -> Result<Option<ModelSelectorAction>, String> {
    let registry = ctx.registry.get().await;
    let instance = ctx
        .store
        .find_provider_instance(provider_id.clone())
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("provider {} not found", provider_id))?;

    let module = registry
        .get(&instance.provider_type)
        .ok_or_else(|| format!("unknown provider type: {}", instance.provider_type))?;

    module.model_selector_action(provider_id).await.map_err(|e| e.to_string())
}

pub async fn on_model_selector_action_clicked(
    ctx: &AppContext,
    provider_id: String,
) -> Result<Option<serde_json::Value>, String> {
    let registry = ctx.registry.get().await;
    let instance = ctx
        .store
        .find_provider_instance(provider_id.clone())
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("provider {} not found", provider_id))?;

    let module = registry
        .get(&instance.provider_type)
        .ok_or_else(|| format!("unknown provider type: {}", instance.provider_type))?;

    module.on_model_selector_action_clicked(provider_id).await.map_err(|e| e.to_string())
}

pub async fn recent_models(ctx: &AppContext, limit: usize) -> Result<Vec<ModelEntry>, String> {
    ctx.store.recent_models(limit).await.map_err(|e| e.to_string())
}

pub async fn frequent_models(
    ctx: &AppContext,
    limit: usize,
    exclude_ids: Vec<i64>,
) -> Result<Vec<ModelEntry>, String> {
    ctx.store.frequent_models(limit, exclude_ids).await.map_err(|e| e.to_string())
}

// --- Search provider operations ---

#[derive(Serialize)]
pub struct SearchProviderEntry {
    pub key: String,
    pub display_name: String,
    pub provider_type: String,
    /// True for dedicated providers (Serper, LangSearch).
    /// False for virtual providers surfaced by model provider instances.
    pub dedicated: bool,
    pub requires_config: bool,
}

pub async fn list_search_providers(ctx: &AppContext) -> Result<Vec<SearchProviderEntry>, String> {
    let registry = ctx.search.get().await;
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

pub async fn list_search_provider_configs(
    ctx: &AppContext,
) -> Result<Vec<search::store::SearchProviderRow>, String> {
    let search_store = search::store::SearchStore::new(ctx.store.tx())
        .await
        .map_err(|e| e.to_string())?;
    search_store.list().await.map_err(|e| e.to_string())
}

pub async fn save_search_provider(
    ctx: &AppContext,
    id: String,
    provider_type: String,
    name: String,
    api_key: Option<String>,
) -> Result<(), String> {
    let search_store = search::store::SearchStore::new(ctx.store.tx())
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

    ctx.bus.send(chat::BusEvent::SearchProvidersChanged {});
    Ok(())
}

pub async fn delete_search_provider(ctx: &AppContext, id: String) -> Result<(), String> {
    let search_store = search::store::SearchStore::new(ctx.store.tx())
        .await
        .map_err(|e| e.to_string())?;

    search_store.delete(id).await.map_err(|e| e.to_string())?;

    ctx.bus.send(chat::BusEvent::SearchProvidersChanged {});
    Ok(())
}

pub async fn search_web(
    ctx: &AppContext,
    provider_key: String,
    query: String,
    max_results: Option<usize>,
) -> Result<Vec<search::SearchResult>, String> {
    let registry = ctx.search.get().await;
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

// --- Project operations ---

pub async fn list_projects(ctx: &AppContext) -> Result<Vec<TrackedProject>, String> {
    ctx.store.list_projects().await.map_err(|e| e.to_string())
}

pub async fn add_project(ctx: &AppContext, project: TrackedProject) -> Result<(), String> {
    ctx.store.add_project(project).await.map_err(|e| e.to_string())
}

pub async fn untrack_project(ctx: &AppContext, project_id: String) -> Result<(), String> {
    ctx.store.untrack_project(project_id).await.map_err(|e| e.to_string())
}

// --- Session operations ---

pub async fn create_session(ctx: &AppContext, project_path: String) -> Result<String, String> {
    let manager = ctx.sessions.get().await;
    let config = session::types::SessionConfig {
        project_path: project_path.into(),
    };
    let id = manager.create(config, &ctx.store).await?;
    Ok(id.0.to_string())
}

pub fn list_profiles(project_path: String) -> Result<Vec<session::profile::SessionProfile>, String> {
    Ok(session::profile::available_profiles(project_path.as_ref()))
}

pub async fn start_session(
    ctx: &AppContext,
    session_id: String,
    profile_id: String,
    branch: Option<String>,
) -> Result<(), String> {
    let manager = ctx.sessions.get().await;
    let uuid = uuid::Uuid::parse_str(&session_id).map_err(|e| e.to_string())?;
    let id = session::types::SessionId(uuid);

    manager
        .start_session(&id, &profile_id, branch, &ctx.store)
        .await
}

pub async fn list_sessions(ctx: &AppContext) -> Result<Vec<session::types::SessionInfo>, String> {
    let manager = ctx.sessions.get().await;
    Ok(manager.list().await)
}

pub async fn destroy_session(ctx: &AppContext, session_id: String) -> Result<(), String> {
    let manager = ctx.sessions.get().await;
    let uuid = uuid::Uuid::parse_str(&session_id).map_err(|e| e.to_string())?;
    let id = session::types::SessionId(uuid);
    manager.destroy(&id, &ctx.store).await?;
    Ok(())
}

// --- Git operations ---

pub fn list_branches(project_path: String) -> Result<Vec<String>, String> {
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

// --- Conversation operations ---

pub async fn set_conversation_search_provider(
    ctx: &AppContext,
    conversation_id: i64,
    key: Option<String>,
) -> Result<(), String> {
    ctx.store
        .set_conversation_search_provider(conversation_id, key)
        .await
        .map_err(|e| e.to_string())
}

pub async fn set_conversation_reasoning(
    ctx: &AppContext,
    conversation_id: i64,
    reasoning: Option<String>,
) -> Result<(), String> {
    ctx.store
        .set_conversation_reasoning(conversation_id, reasoning)
        .await
        .map_err(|e| e.to_string())
}

pub async fn create_conversation(
    ctx: &AppContext,
    provider_id: String,
    external_id: String,
    display_name: String,
    vendor: String,
) -> Result<i64, String> {
    let id = ctx
        .store
        .create_conversation(provider_id, external_id, display_name, vendor)
        .await
        .map_err(|e| e.to_string())?;

    ctx.store
        .insert_system_prompt(id, chat::SYSTEM_PROMPT.into())
        .await
        .map_err(|e| e.to_string())?;

    ctx.bus.send(chat::BusEvent::ConversationCreated { conversation_id: id });
    Ok(id)
}

pub async fn list_conversations(ctx: &AppContext) -> Result<Vec<Conversation>, String> {
    ctx.store.list_conversations().await.map_err(|e| e.to_string())
}

pub async fn delete_conversation(ctx: &AppContext, conversation_id: i64) -> Result<(), String> {
    ctx.store
        .delete_conversation(conversation_id)
        .await
        .map_err(|e| e.to_string())
}

pub async fn list_blocks(ctx: &AppContext, conversation_id: i64) -> Result<Vec<Block>, String> {
    ctx.store
        .list_blocks(conversation_id)
        .await
        .map_err(|e| e.to_string())
}

pub async fn render_conversation(
    ctx: &AppContext,
    conversation_id: i64,
) -> Result<String, String> {
    let blocks = ctx.store.list_blocks(conversation_id).await.map_err(|e| e.to_string())?;
    Ok(crate::llm::render::render_conversation(&blocks))
}

pub async fn find_block(ctx: &AppContext, block_id: i64) -> Result<Option<Block>, String> {
    ctx.store
        .find_block(block_id)
        .await
        .map_err(|e| e.to_string())
}

#[allow(clippy::too_many_arguments)]
pub async fn fork_conversation(
    ctx: &AppContext,
    conversation_id: i64,
    block_id: i64,
    provider_id: Option<String>,
    external_id: Option<String>,
    display_name: Option<String>,
    vendor: Option<String>,
    search_provider_key: Option<String>,
    reasoning: Option<String>,
) -> Result<(), String> {
    let fork_id = ctx
        .store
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

    ctx.bus.send(chat::BusEvent::ConversationCreated { conversation_id: fork_id });
    // Forks are born with blocks already in the DB; unlatch so the scheduler's
    // ratchet can drive the fork's tail and start streaming.
    ctx.bus.send(chat::BusEvent::UnlatchRequested { conversation_id: fork_id });
    Ok(())
}

pub async fn unlink_conversation(ctx: &AppContext, conversation_id: i64) -> Result<(), String> {
    ctx.store
        .unlink_conversation(conversation_id)
        .await
        .map_err(|e| e.to_string())
}

pub async fn list_branch_points(
    ctx: &AppContext,
    conversation_id: i64,
) -> Result<Vec<BranchPoint>, String> {
    ctx.store
        .branch_points(conversation_id)
        .await
        .map_err(|e| e.to_string())
}

pub async fn save_draft(
    ctx: &AppContext,
    conversation_id: i64,
    blocks: Vec<InputBlock>,
) -> Result<(), String> {
    ctx.store
        .save_draft(conversation_id, blocks)
        .await
        .map_err(|e| e.to_string())
}

pub async fn load_draft(
    ctx: &AppContext,
    conversation_id: i64,
) -> Result<Vec<DraftBlock>, String> {
    ctx.store
        .load_draft(conversation_id)
        .await
        .map_err(|e| e.to_string())
}

// --- Turn/agency intents ---
//
// Pure intent translation: a client request becomes a `bus.send`, the
// conversation actor does the real work (DECISIONS.md "IPC Command Pattern",
// category 3). Both transports route through these, so the event construction
// exists exactly once.

/// Intent: interrupt the active stream on a conversation.
pub fn interrupt_conversation(ctx: &AppContext, conversation_id: i64) {
    ctx.bus.send(chat::BusEvent::InterruptRequested { conversation_id });
}

/// Intent: unlatch a single conversation so it can process events.
pub fn unlatch_conversation(ctx: &AppContext, conversation_id: i64) {
    ctx.bus.send(chat::BusEvent::UnlatchRequested { conversation_id });
}

/// Intent: unlatch all conversations at once.
pub fn unlatch_all(ctx: &AppContext) {
    ctx.bus.send(chat::BusEvent::UnlatchAll {});
}

/// Intent: submit the human's decision on an approval request.
pub fn submit_approval_decision(
    ctx: &AppContext,
    conversation_id: i64,
    request_block_id: i64,
    decision: ApprovalChoice,
    system_reason: Option<String>,
    user_reason: Option<String>,
) {
    ctx.bus.send(chat::BusEvent::ApprovalSubmitted {
        conversation_id,
        request_block_id,
        decision,
        system_reason,
        user_reason,
    });
}

/// Intent: promote a saved draft and start the turn loop.
pub fn promote_draft(ctx: &AppContext, conversation_id: i64) {
    ctx.bus.send(chat::BusEvent::DraftPromoted { conversation_id });
}

/// Intent: append user blocks directly (bypasses draft system).
pub fn append_user_message(ctx: &AppContext, conversation_id: i64, blocks: Vec<InputBlock>) {
    ctx.bus.send(chat::BusEvent::BlocksAppended {
        conversation_id,
        blocks,
    });
}

/// Fork a conversation at a user-message group and drive the fork.
///
/// `block_id` identifies any block inside the target user message; the store
/// walks role-contiguous group bounds internally. `edit` (when present)
/// replaces the group's blocks; `new_thread` makes a parentless fork with the
/// group deep-copied. The store runs the whole fork in one transaction, and the
/// scheduler picks up the new conversation via the db update_hook.
#[allow(clippy::too_many_arguments)]
pub async fn fork_and_send(
    ctx: &AppContext,
    conversation_id: i64,
    block_id: i64,
    edit: Option<Vec<InputBlock>>,
    new_thread: Option<bool>,
    provider_id: Option<String>,
    external_id: Option<String>,
    display_name: Option<String>,
    vendor: Option<String>,
    reasoning: Option<String>,
) -> Result<(), String> {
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

    let fork_id = ctx
        .store
        .fork_continuation(conversation_id, block_id, continuation, model)
        .await
        .map_err(|e| e.to_string())?;

    ctx.bus.send(chat::BusEvent::ConversationCreated { conversation_id: fork_id });
    // Forks are born with blocks already in the DB; unlatch so the scheduler's
    // ratchet can drive the fork's tail and start streaming.
    ctx.bus.send(chat::BusEvent::UnlatchRequested { conversation_id: fork_id });
    Ok(())
}
