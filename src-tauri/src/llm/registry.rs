use std::collections::HashMap;

use rusqlite::Connection;
use tracing::{info, warn};

use crate::store::{Store, StoreError};

use super::provider_module::ProviderModule;

/// Type-keyed lookup of provider modules. Managed as Tauri state.
/// Each module is registered once on startup with its `type_id`.
pub struct ProviderRegistry {
    modules: HashMap<&'static str, Box<dyn ProviderModule>>,
}

impl ProviderRegistry {
    pub fn new() -> Self {
        Self {
            modules: HashMap::new(),
        }
    }

    pub fn register(&mut self, module: Box<dyn ProviderModule>) {
        let key = module.type_id();
        self.modules.insert(key, module);
    }

    pub fn get(&self, type_id: &str) -> Option<&dyn ProviderModule> {
        self.modules.get(type_id).map(|m| m.as_ref())
    }

    pub fn all(&self) -> impl Iterator<Item = &dyn ProviderModule> {
        self.modules.values().map(|m| m.as_ref())
    }

    /// Call `initialize_storage` on every registered module.
    pub fn initialize_all(&self, conn: &Connection) -> Result<(), StoreError> {
        for module in self.modules.values() {
            module.initialize_storage(conn)?;
        }
        Ok(())
    }

    /// Run `startup_init` for every existing provider instance.
    /// Reads each instance's config, calls the module's async init, and
    /// persists any updated config back. Errors are logged per-instance
    /// (the existing config is kept on failure).
    pub async fn startup_init_all(&self, store: &Store) {
        let instances = match store.list_provider_instances() {
            Ok(v) => v,
            Err(e) => {
                warn!(error = %e, "failed to list provider instances for startup init");
                return;
            }
        };

        for instance in &instances {
            let Some(module) = self.get(&instance.provider_type) else {
                continue;
            };

            let config = match store.with_conn(|conn| module.get_config(conn, &instance.id)) {
                Ok(c) => c,
                Err(e) => {
                    warn!(
                        provider = %instance.name,
                        error = %e,
                        "failed to read config for startup init"
                    );
                    continue;
                }
            };

            match module.startup_init(config).await {
                Ok(updated) => {
                    if let Err(e) = store.with_conn(|conn| {
                        module.save_config(conn, &instance.id, updated)
                    }) {
                        warn!(
                            provider = %instance.name,
                            error = %e,
                            "failed to save updated config after startup init"
                        );
                    }
                }
                Err(e) => {
                    info!(
                        provider = %instance.name,
                        error = %e,
                        "startup init failed, keeping cached config"
                    );
                }
            }
        }
    }
}
