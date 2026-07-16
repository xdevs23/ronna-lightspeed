//! Core bootstrap — the one construction path for a running Ronna core,
//! shared by every transport shell (the Tauri desktop app today, `ronna
//! serve` headless). A shell calls [`open`] synchronously to build the
//! [`AppContext`], wires its own transport around the returned handles, and
//! then drives [`start`] inside a tokio runtime to spawn the reactor and run
//! the deferred init. Neither shell carries any of this logic itself
//! (docs/client-server.md §3: shells have zero application behavior).

use std::path::Path;
use std::sync::Arc;

use crate::app_context::{AppContext, HarnessLocator};
use crate::deferred::Deferred;
use crate::runtime::mcp::McpServer;
use crate::store::{Store, StoreError};
use crate::turns::EventBus;
use crate::platform::Platform as _;
use crate::{file_store, http, llm, platform, search, session::manager::SessionManager, tools, turns};

/// A constructed-but-not-yet-started core: the context every adapter clones,
/// plus the pre-bound MCP server (bound synchronously so its port exists
/// before any provider config is built).
pub struct Core {
    pub ctx: AppContext,
    mcp_server: Arc<McpServer>,
    mcp_listener: std::net::TcpListener,
}

/// Open the store and assemble the core's shared handles. Pure construction —
/// nothing is spawned and no runtime is required yet.
pub fn open(db_path: &Path, config_dir: &Path, harness: HarnessLocator) -> Result<Core, StoreError> {
    tracing::info!(db = %db_path.display(), "opening database");
    let store = Store::open(db_path, config_dir)?;
    let bus = Arc::new(EventBus::new());

    let tool_registry = Arc::new(tools::ToolRegistry::with_builtins());
    let (mcp_server, mcp_listener) = McpServer::bind(
        tool_registry.definitions(),
        store.clone(),
        bus.clone(),
    )
    .map_err(|e| StoreError::Other(format!("failed to bind MCP server: {e}")))?;

    let ctx = AppContext {
        store,
        bus,
        registry: Deferred::new(),
        search: Deferred::new(),
        file_store: Deferred::new(),
        sessions: Deferred::new(),
        tools: tool_registry,
        harness,
    };

    Ok(Core { ctx, mcp_server, mcp_listener })
}

/// Start the core: spawn the MCP server and the Lattice reactor, then run the
/// deferred init to completion — build the provider registry, load the
/// session manager, assemble the search registry (dedicated + virtual
/// providers), create the file store, publish everything through the
/// `Deferred` handles (this is what flips the readiness probe), and finally
/// run each provider's startup init.
///
/// Must be polled inside a tokio runtime (the core's tasks `tokio::spawn`).
pub async fn start(core: Core) {
    let Core { ctx, mcp_server, mcp_listener } = core;

    mcp_server.spawn(mcp_listener);
    turns::spawn_reactor(ctx.clone());

    let store = ctx.store.clone();
    let tx = store.tx();

    tracing::info!("deferred init: building registry");
    let registry = llm::build_registry(mcp_server.clone(), tx, ctx.bus.clone()).await;
    tracing::info!("deferred init: registry built");

    let manager = SessionManager::load(&store).await;
    tracing::info!("deferred init: session manager loaded");

    // Build search registry from saved configs + virtual providers.
    let search_reg = search::SearchRegistry::new();

    // Dedicated providers from the store.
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

    // Virtual providers from model provider instances.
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
    let fs = file_store::FileStore::new(store.clone(), &data_dir, http::client())
        .expect("failed to create file store");

    ctx.registry.handle().set(registry);
    ctx.sessions.handle().set(manager);
    ctx.search.handle().set(search_reg);
    ctx.file_store.handle().set(Arc::new(fs));
    tracing::info!("deferred init: state published");

    ctx.registry.get().await.startup_init_all(&store).await;
    tracing::info!("deferred init: startup_init_all done");
}
