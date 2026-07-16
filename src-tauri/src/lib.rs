// !! This file is the Tauri desktop shell: the #[tauri::command] adapters, the
// !! Builder/setup wiring, and window glue. All application behavior lives in
// !! the `ronna_server` crate (docs/client-server.md §3). Every command is a
// !! thin adapter that resolves the shared `AppContext` and calls the SAME
// !! `ronna_server::api` function the WebSocket RPC dispatcher calls — one
// !! implementation per operation, two transports. Do NOT add domain logic
// !! here — it belongs in a `ronna_server` module.

use ronna_server::api::{self, ProviderInstanceRow, SearchProviderEntry};
use ronna_server::chat::{
    ApprovalChoice, Block, BranchPoint, Conversation, DraftBlock, InputBlock, ModelEntry,
};
use ronna_server::llm::provider_module::ModelSelectorAction;
use ronna_server::platform::Platform;
use ronna_server::project::tracked::TrackedProject;
use ronna_server::search;
use ronna_server::session;
use ronna_server::session::types::SessionInfo;
use ronna_server::turns::{PushEnvelope, PushSink};
use ronna_server::{bootstrap, llm, platform, AppContext, HarnessLocator};
use std::sync::{Arc, Mutex};
use tauri::Manager;
use tracing_subscriber::{EnvFilter, fmt};

#[tauri::command]
fn log_frontend(tag: String, msg: String) {
    api::log_frontend(tag, msg);
}

// --- Desktop hints ---

// Shell-only by design: a webview rendering hint (Wayland SSD detection) is a
// shell affordance, not application behavior — it has no RPC sibling.
#[tauri::command]
fn show_window_controls() -> bool {
    !platform::wayland::compositor_supports_ssd()
}

// --- Provider commands ---

#[tauri::command]
async fn probe_provider(
    type_id: String,
    ctx: tauri::State<'_, AppContext>,
) -> Result<serde_json::Value, String> {
    api::probe_provider(&ctx, type_id).await
}

#[tauri::command]
async fn list_provider_instances(
    ctx: tauri::State<'_, AppContext>,
) -> Result<Vec<ProviderInstanceRow>, String> {
    api::list_provider_instances(&ctx).await
}

#[tauri::command]
async fn get_provider_config(
    provider_id: String,
    ctx: tauri::State<'_, AppContext>,
) -> Result<serde_json::Value, String> {
    api::get_provider_config(&ctx, provider_id).await
}

#[tauri::command]
async fn save_provider_config(
    provider_id: String,
    config: serde_json::Value,
    ctx: tauri::State<'_, AppContext>,
) -> Result<(), String> {
    api::save_provider_config(&ctx, provider_id, config).await
}

#[tauri::command]
async fn save_provider_instance(
    id: String,
    type_id: String,
    name: String,
    config: serde_json::Value,
    ctx: tauri::State<'_, AppContext>,
) -> Result<(), String> {
    api::save_provider_instance(&ctx, id, type_id, name, config).await
}

#[tauri::command]
async fn delete_provider_instance(
    provider_id: String,
    ctx: tauri::State<'_, AppContext>,
) -> Result<(), String> {
    api::delete_provider_instance(&ctx, provider_id).await
}

#[tauri::command]
async fn list_models(
    provider_id: String,
    ctx: tauri::State<'_, AppContext>,
) -> Result<Vec<llm::types::ModelInfo>, String> {
    api::list_models(&ctx, provider_id).await
}

#[tauri::command]
async fn list_all_models(
    ctx: tauri::State<'_, AppContext>,
) -> Result<Vec<ModelEntry>, String> {
    api::list_all_models(&ctx).await
}

#[tauri::command]
async fn provider_preflight(
    provider_id: String,
    on_progress: tauri::ipc::Channel<String>,
    ctx: tauri::State<'_, AppContext>,
) -> Result<(), String> {
    let progress: api::Progress = Box::new(move |msg| {
        let _ = on_progress.send(msg);
    });
    api::provider_preflight(&ctx, provider_id, progress).await
}

#[tauri::command]
async fn start_provider_auth(
    provider_type: String,
    config: serde_json::Value,
    ctx: tauri::State<'_, AppContext>,
) -> Result<serde_json::Value, String> {
    api::start_provider_auth(&ctx, provider_type, config).await
}

#[tauri::command]
async fn poll_provider_auth(
    provider_type: String,
    config: serde_json::Value,
    poll_data: serde_json::Value,
    ctx: tauri::State<'_, AppContext>,
) -> Result<serde_json::Value, String> {
    api::poll_provider_auth(&ctx, provider_type, config, poll_data).await
}

#[tauri::command]
async fn get_model_selector_action(
    provider_id: String,
    ctx: tauri::State<'_, AppContext>,
) -> Result<Option<ModelSelectorAction>, String> {
    api::get_model_selector_action(&ctx, provider_id).await
}

#[tauri::command]
async fn on_model_selector_action_clicked(
    provider_id: String,
    ctx: tauri::State<'_, AppContext>,
) -> Result<Option<serde_json::Value>, String> {
    api::on_model_selector_action_clicked(&ctx, provider_id).await
}

#[tauri::command]
async fn recent_models(
    limit: usize,
    ctx: tauri::State<'_, AppContext>,
) -> Result<Vec<ModelEntry>, String> {
    api::recent_models(&ctx, limit).await
}

#[tauri::command]
async fn frequent_models(
    limit: usize,
    exclude_ids: Vec<i64>,
    ctx: tauri::State<'_, AppContext>,
) -> Result<Vec<ModelEntry>, String> {
    api::frequent_models(&ctx, limit, exclude_ids).await
}

// --- Search provider commands ---

#[tauri::command]
async fn list_search_providers(
    ctx: tauri::State<'_, AppContext>,
) -> Result<Vec<SearchProviderEntry>, String> {
    api::list_search_providers(&ctx).await
}

#[tauri::command]
async fn list_search_provider_configs(
    ctx: tauri::State<'_, AppContext>,
) -> Result<Vec<search::store::SearchProviderRow>, String> {
    api::list_search_provider_configs(&ctx).await
}

#[tauri::command]
async fn save_search_provider(
    id: String,
    provider_type: String,
    name: String,
    api_key: Option<String>,
    ctx: tauri::State<'_, AppContext>,
) -> Result<(), String> {
    api::save_search_provider(&ctx, id, provider_type, name, api_key).await
}

#[tauri::command]
async fn delete_search_provider(
    id: String,
    ctx: tauri::State<'_, AppContext>,
) -> Result<(), String> {
    api::delete_search_provider(&ctx, id).await
}

#[tauri::command]
async fn search_web(
    provider_key: String,
    query: String,
    max_results: Option<usize>,
    ctx: tauri::State<'_, AppContext>,
) -> Result<Vec<search::SearchResult>, String> {
    api::search_web(&ctx, provider_key, query, max_results).await
}

// --- Project commands ---

#[tauri::command]
async fn list_projects(
    ctx: tauri::State<'_, AppContext>,
) -> Result<Vec<TrackedProject>, String> {
    api::list_projects(&ctx).await
}

#[tauri::command]
async fn add_project(
    project: TrackedProject,
    ctx: tauri::State<'_, AppContext>,
) -> Result<(), String> {
    api::add_project(&ctx, project).await
}

#[tauri::command]
async fn untrack_project(
    project_id: String,
    ctx: tauri::State<'_, AppContext>,
) -> Result<(), String> {
    api::untrack_project(&ctx, project_id).await
}

// --- Session commands ---

#[tauri::command]
async fn create_session(
    project_path: String,
    ctx: tauri::State<'_, AppContext>,
) -> Result<String, String> {
    api::create_session(&ctx, project_path).await
}

#[tauri::command]
fn list_profiles(project_path: String) -> Result<Vec<session::profile::SessionProfile>, String> {
    api::list_profiles(project_path)
}

#[tauri::command]
async fn start_session(
    session_id: String,
    profile_id: String,
    branch: Option<String>,
    ctx: tauri::State<'_, AppContext>,
) -> Result<(), String> {
    api::start_session(&ctx, session_id, profile_id, branch).await
}

#[tauri::command]
async fn list_sessions(
    ctx: tauri::State<'_, AppContext>,
) -> Result<Vec<SessionInfo>, String> {
    api::list_sessions(&ctx).await
}

#[tauri::command]
async fn destroy_session(
    session_id: String,
    ctx: tauri::State<'_, AppContext>,
) -> Result<(), String> {
    api::destroy_session(&ctx, session_id).await
}

// --- Chat commands ---

#[tauri::command]
async fn set_conversation_search_provider(
    conversation_id: i64,
    key: Option<String>,
    ctx: tauri::State<'_, AppContext>,
) -> Result<(), String> {
    api::set_conversation_search_provider(&ctx, conversation_id, key).await
}

#[tauri::command]
async fn set_conversation_reasoning(
    conversation_id: i64,
    reasoning: Option<String>,
    ctx: tauri::State<'_, AppContext>,
) -> Result<(), String> {
    api::set_conversation_reasoning(&ctx, conversation_id, reasoning).await
}

#[tauri::command]
async fn create_conversation(
    provider_id: String,
    external_id: String,
    display_name: String,
    vendor: String,
    ctx: tauri::State<'_, AppContext>,
) -> Result<i64, String> {
    api::create_conversation(&ctx, provider_id, external_id, display_name, vendor).await
}

#[tauri::command]
async fn list_conversations(
    ctx: tauri::State<'_, AppContext>,
) -> Result<Vec<Conversation>, String> {
    api::list_conversations(&ctx).await
}

#[tauri::command]
async fn delete_conversation(
    conversation_id: i64,
    ctx: tauri::State<'_, AppContext>,
) -> Result<(), String> {
    api::delete_conversation(&ctx, conversation_id).await
}

#[tauri::command]
async fn list_blocks(
    conversation_id: i64,
    ctx: tauri::State<'_, AppContext>,
) -> Result<Vec<Block>, String> {
    api::list_blocks(&ctx, conversation_id).await
}

#[tauri::command]
async fn render_conversation(
    conversation_id: i64,
    ctx: tauri::State<'_, AppContext>,
) -> Result<String, String> {
    api::render_conversation(&ctx, conversation_id).await
}

#[tauri::command]
async fn find_block(
    block_id: i64,
    ctx: tauri::State<'_, AppContext>,
) -> Result<Option<Block>, String> {
    api::find_block(&ctx, block_id).await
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
    ctx: tauri::State<'_, AppContext>,
) -> Result<(), String> {
    api::fork_conversation(
        &ctx,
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
}

#[tauri::command]
async fn unlink_conversation(
    conversation_id: i64,
    ctx: tauri::State<'_, AppContext>,
) -> Result<(), String> {
    api::unlink_conversation(&ctx, conversation_id).await
}

#[tauri::command]
async fn list_branch_points(
    conversation_id: i64,
    ctx: tauri::State<'_, AppContext>,
) -> Result<Vec<BranchPoint>, String> {
    api::list_branch_points(&ctx, conversation_id).await
}

#[tauri::command]
async fn save_draft(
    conversation_id: i64,
    blocks: Vec<InputBlock>,
    ctx: tauri::State<'_, AppContext>,
) -> Result<(), String> {
    api::save_draft(&ctx, conversation_id, blocks).await
}

#[tauri::command]
async fn load_draft(
    conversation_id: i64,
    ctx: tauri::State<'_, AppContext>,
) -> Result<Vec<DraftBlock>, String> {
    api::load_draft(&ctx, conversation_id).await
}

// --- Git commands ---

#[tauri::command]
fn list_branches(project_path: String) -> Result<Vec<String>, String> {
    api::list_branches(project_path)
}

// --- Turn/agency intent commands ---

/// A push subscriber backed by a single, swappable Tauri IPC `Channel`. The
/// subscriber-hub primitive (`ronna_server::turns::EventBus`) fans typed
/// envelopes out to every sink; this one folds `seq`/`ts` into the event JSON —
/// the exact shape this frontend has always received over IPC. (The WebSocket
/// transport sends the same envelope as a typed `ServerMessage::Push` frame
/// instead.)
///
/// This mirrors the pre-split `EventBus`'s single-slot `Mutex<Option<Channel>>`
/// exactly: the desktop shell has one window, and re-subscribing (a webview
/// reload / dev-server HMR that re-runs the mount) REPLACES the channel via
/// [`ChannelSink::set`] rather than accumulating a second live sink that would
/// double-deliver every future event. This sink is attached to the hub once at
/// setup and lives for the process; `deliver` therefore never prunes it — a
/// send failure is logged and ignored, just as the old bus did.
struct ChannelSink(Mutex<Option<tauri::ipc::Channel<serde_json::Value>>>);

impl ChannelSink {
    fn new() -> Self {
        Self(Mutex::new(None))
    }

    /// Install (or replace) the window's event channel — the single-subscriber
    /// swap the pre-split bus performed on every `subscribe_event_bus`.
    fn set(&self, channel: tauri::ipc::Channel<serde_json::Value>) {
        *self.0.lock().unwrap() = Some(channel);
    }
}

impl PushSink for ChannelSink {
    fn deliver(&self, envelope: &PushEnvelope) -> bool {
        let guard = self.0.lock().unwrap();
        let Some(channel) = guard.as_ref() else {
            return true; // no subscriber yet — keep the persistent sink attached
        };
        let mut json = match serde_json::to_value(&envelope.event) {
            Ok(json) => json,
            Err(e) => {
                tracing::error!(error = %e, "event bus: serialization failed");
                return true;
            }
        };
        json["seq"] = serde_json::Value::Number(envelope.seq.into());
        json["ts"] = serde_json::Value::Number(envelope.ts.into());
        if let Err(e) = channel.send(json) {
            tracing::warn!(error = %e, seq = envelope.seq, "event bus: send failed");
        }
        true // one persistent shell sink, never pruned (old single-slot semantics)
    }
}

/// IPC: install the frontend's event channel on the process-lifetime
/// `ChannelSink`. The sink itself is attached to the push hub once at setup
/// (live-only, `replay_after = None` — today's client re-fetches state via
/// `BlocksChanged` rather than replaying the push tail); each call here just
/// swaps the underlying channel, so a re-subscribe replaces rather than stacks.
#[tauri::command]
fn subscribe_event_bus(
    channel: tauri::ipc::Channel<serde_json::Value>,
    sink: tauri::State<'_, Arc<ChannelSink>>,
) {
    sink.set(channel);
    tracing::info!("event bus: subscriber connected");
}

/// IPC: interrupt the active stream on a conversation.
#[tauri::command]
fn interrupt_conversation(
    conversation_id: i64,
    ctx: tauri::State<'_, AppContext>,
) -> Result<(), String> {
    api::interrupt_conversation(&ctx, conversation_id);
    Ok(())
}

/// IPC: unlatch a single conversation so it can process events.
#[tauri::command]
fn unlatch_conversation(
    conversation_id: i64,
    ctx: tauri::State<'_, AppContext>,
) -> Result<(), String> {
    api::unlatch_conversation(&ctx, conversation_id);
    Ok(())
}

/// IPC: unlatch all conversations at once.
#[tauri::command]
fn unlatch_all(ctx: tauri::State<'_, AppContext>) -> Result<(), String> {
    api::unlatch_all(&ctx);
    Ok(())
}

/// IPC: submit the human's decision on an approval request.
#[tauri::command]
fn submit_approval_decision(
    conversation_id: i64,
    request_block_id: i64,
    decision: ApprovalChoice,
    system_reason: Option<String>,
    user_reason: Option<String>,
    ctx: tauri::State<'_, AppContext>,
) -> Result<(), String> {
    api::submit_approval_decision(
        &ctx,
        conversation_id,
        request_block_id,
        decision,
        system_reason,
        user_reason,
    );
    Ok(())
}

/// IPC: promote a saved draft and start the turn loop.
#[tauri::command]
fn promote_draft(
    conversation_id: i64,
    ctx: tauri::State<'_, AppContext>,
) -> Result<(), String> {
    api::promote_draft(&ctx, conversation_id);
    Ok(())
}

/// IPC: append user blocks directly (bypasses draft system).
#[tauri::command]
fn append_user_message(
    conversation_id: i64,
    blocks: Vec<InputBlock>,
    ctx: tauri::State<'_, AppContext>,
) -> Result<(), String> {
    api::append_user_message(&ctx, conversation_id, blocks);
    Ok(())
}

/// IPC: fork a conversation at a user-message group and drive the fork.
#[tauri::command]
async fn fork_and_send(
    conversation_id: i64,
    block_id: i64,
    edit: Option<Vec<InputBlock>>,
    new_thread: Option<bool>,
    provider_id: Option<String>,
    external_id: Option<String>,
    display_name: Option<String>,
    vendor: Option<String>,
    reasoning: Option<String>,
    ctx: tauri::State<'_, AppContext>,
) -> Result<(), String> {
    api::fork_and_send(
        &ctx,
        conversation_id,
        block_id,
        edit,
        new_thread,
        provider_id,
        external_id,
        display_name,
        vendor,
        reasoning,
    )
    .await
}

pub fn run() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        EnvFilter::new("info,lopdf=warn,reqwest=warn,hyper=warn,hyper_util=warn")
    });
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
            platform::ensure_directories()?;

            let config_dir = platform::current().config_dir();
            let data_dir = platform::current().data_dir();
            let db_path = data_dir.join("ronna.db");

            // Tauri resolves its bundle resource dir; the core harness locator
            // consults it after the FHS tier and before the dev fallback.
            let resource_harness = app
                .path()
                .resolve("harness/runtime", tauri::path::BaseDirectory::Resource)
                .ok();

            // One core, built by the shared bootstrap (the same path `ronna
            // serve` takes). The commands resolve the managed `AppContext`;
            // the reactor and deferred init run inside the Tauri (tokio)
            // runtime so the core's `tokio::spawn` calls have an ambient
            // runtime.
            let core = bootstrap::open(
                &db_path,
                &config_dir,
                HarnessLocator::with_resource_dir(resource_harness),
            )
            .expect("failed to open core");

            // The window's push subscriber: one persistent sink attached to the
            // hub for the process, its channel swapped in by `subscribe_event_bus`
            // (single-subscriber replace semantics, matching the pre-split bus).
            let channel_sink = Arc::new(ChannelSink::new());
            core.ctx.bus.attach(channel_sink.clone(), None);
            app.manage(channel_sink);

            app.manage(core.ctx.clone());
            tauri::async_runtime::spawn(bootstrap::start(core));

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
            promote_draft,
            append_user_message,
            fork_and_send,
            save_draft,
            load_draft,
            fork_conversation,
            unlink_conversation,
            list_branch_points,
            interrupt_conversation,
            submit_approval_decision,
            unlatch_conversation,
            unlatch_all,
            subscribe_event_bus,
            log_frontend,
            start_provider_auth,
            poll_provider_auth,
            get_model_selector_action,
            on_model_selector_action_clicked,
        ])
        .run(tauri::generate_context!())
        .expect("failed to run Ronna Lightspeed");
}
