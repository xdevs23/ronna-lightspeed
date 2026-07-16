//! [`AppContext`] — the Tauri-free service locator.
//!
//! Before the client-server split the core resolved its collaborators through
//! `tauri::AppHandle::state::<T>()`. That coupled every spawned task — the
//! agency scheduler, the metadata subsystem, the tool runner, the ingestion
//! reader — to Tauri's managed-state container. `AppContext` replaces it with a
//! plain, cloneable bundle of the exact handles the core needs. Cloning is
//! cheap: `Store` is a channel handle, the registries are `Deferred` (shared
//! `OnceCell`), and the rest are `Arc`.
//!
//! The desktop shell (src-tauri) and the Phase B axum layer each build one
//! `AppContext` in their setup and hand it to `turns::spawn_reactor`; every
//! command/RPC adapter reaches the same underlying services.

use std::path::PathBuf;
use std::sync::Arc;

use crate::deferred::Deferred;
use crate::file_store::FileStore;
use crate::llm::ProviderRegistry;
use crate::search::SearchRegistry;
use crate::session::manager::SessionManager;
use crate::store::Store;
use crate::tools::ToolRegistry;
use crate::turns::EventBus;

/// The core's shared handles, cloneable and Tauri-free. Every spawned core
/// task takes one of these instead of an `AppHandle`.
#[derive(Clone)]
pub struct AppContext {
    pub store: Store,
    pub bus: Arc<EventBus>,
    pub registry: Deferred<ProviderRegistry>,
    pub search: Deferred<SearchRegistry>,
    pub file_store: Deferred<Arc<FileStore>>,
    pub sessions: Deferred<SessionManager>,
    pub tools: Arc<ToolRegistry>,
    pub harness: HarnessLocator,
}

impl AppContext {
    /// Server-level readiness: the deferred init has published every handle.
    /// This is what the `/.well-known/ronna/environment` probe reports —
    /// clients poll it before attaching (docs/client-server.md §2).
    pub fn ready(&self) -> bool {
        self.registry.is_set()
            && self.search.is_set()
            && self.file_store.is_set()
            && self.sessions.is_set()
    }

    /// A minimal context for unit tests: real store, bus, and tool registry;
    /// the deferred registries are left unresolved (tests that reach them would
    /// hang, which is the point — a test that needs a provider wires a stub
    /// through the tool registry instead) and the harness resolves to the dev
    /// tree.
    #[cfg(test)]
    pub(crate) fn for_test(store: Store, bus: Arc<EventBus>, tools: Arc<ToolRegistry>) -> Self {
        Self {
            store,
            bus,
            registry: Deferred::new(),
            search: Deferred::new(),
            file_store: Deferred::new(),
            sessions: Deferred::new(),
            tools,
            harness: HarnessLocator::new(),
        }
    }
}

/// Locates the shipped harness runtime directory (`harness/runtime`) without a
/// Tauri handle. Preserves the original three-tier resolution, with the
/// Tauri-bundle resource path replaced by an optional shell-provided override:
///
/// 1. FHS install — `$out/share/ronna-lightspeed/harness/runtime` (the nix
///    `buildRustPackage` layout).
/// 2. `resource_dir` — the desktop shell resolves its bundle resource dir
///    (Tauri's `BaseDirectory::Resource`) once and injects it here; a headless
///    server leaves it `None`.
/// 3. Dev — relative to the crate's manifest dir.
#[derive(Clone, Default)]
pub struct HarnessLocator {
    resource_dir: Option<PathBuf>,
}

impl HarnessLocator {
    /// A locator with no shell-provided resource dir — FHS + dev only. Used by
    /// headless servers, tests, and CLI tools.
    pub fn new() -> Self {
        Self::default()
    }

    /// A locator that also consults a shell-provided resource path (already
    /// pointing at `harness/runtime`). Consulted only if it exists on disk, so
    /// a stale override never shadows the dev fallback.
    pub fn with_resource_dir(resource_dir: Option<PathBuf>) -> Self {
        Self { resource_dir }
    }

    /// Resolve the harness runtime directory.
    pub fn resolve(&self) -> PathBuf {
        // 1. FHS install: $out/share/ronna-lightspeed/harness/runtime
        if let Ok(exe) = std::env::current_exe() {
            let fhs = exe
                .parent() // bin/
                .and_then(|p| p.parent()) // $out/
                .map(|p| p.join("share/ronna-lightspeed/harness/runtime"));
            if let Some(p) = fhs {
                if p.exists() {
                    return p;
                }
            }
        }

        // 2. Shell-provided resource dir (Tauri bundle — AppImage, deb, …).
        if let Some(resource) = &self.resource_dir {
            if resource.exists() {
                return resource.clone();
            }
        }

        // 3. Dev mode — relative to CARGO_MANIFEST_DIR.
        crate::runtime::harness_path_dev()
    }
}
