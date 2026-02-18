use std::collections::HashMap;

use rusqlite::Connection;

use crate::store::StoreError;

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
}
