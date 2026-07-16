use std::collections::HashMap;

use tracing::{info, warn};

use crate::store::Store;

use super::provider_module::ProviderModule;

/// Type-keyed lookup of provider modules. Held in `AppContext.registry`
/// (a `Deferred`, published once the registry is built).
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

    /// Run `startup_init` for every existing provider instance.
    pub async fn startup_init_all(&self, store: &Store) {
        let instances = match store.list_provider_instances().await {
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

            let config = match module.get_config(instance.id.clone()).await {
                Ok(Some(c)) => c,
                Ok(None) => continue,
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
                    if let Err(e) = module.save_config(instance.id.clone(), updated).await {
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
