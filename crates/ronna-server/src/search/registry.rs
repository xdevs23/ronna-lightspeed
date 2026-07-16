use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use super::{SearchError, SearchProvider, SearchQuery, SearchResult};

/// Aggregates all available search providers — both dedicated (Brave, DDG)
/// and virtual (surfaced by model provider instances at runtime).
///
/// Virtual providers are refreshed whenever model provider instances change.
/// Dedicated providers are registered once at startup.
pub struct SearchRegistry {
    /// Dedicated providers keyed by a static identifier (e.g., "duckduckgo", "brave").
    dedicated: RwLock<HashMap<String, Arc<dyn SearchProvider>>>,
    /// Virtual providers surfaced by model provider instances, keyed by provider_key().
    virtual_providers: RwLock<HashMap<String, Arc<dyn SearchProvider>>>,
}

impl SearchRegistry {
    pub fn new() -> Self {
        Self {
            dedicated: RwLock::new(HashMap::new()),
            virtual_providers: RwLock::new(HashMap::new()),
        }
    }

    /// Register a dedicated search provider (Serper, LangSearch, etc.).
    pub fn register_dedicated(&self, provider: Arc<dyn SearchProvider>) {
        let key = provider.provider_key();
        self.dedicated.write().unwrap().insert(key, provider);
    }

    /// Remove a dedicated search provider by key.
    pub fn remove_dedicated(&self, key: &str) {
        self.dedicated.write().unwrap().remove(key);
    }

    /// Clear all dedicated providers. Used before a full rebuild.
    pub fn clear_dedicated(&self) {
        self.dedicated.write().unwrap().clear();
    }

    /// Replace all virtual providers. Called when model provider instances
    /// are created, updated, or deleted.
    pub fn refresh_virtual(&self, providers: Vec<Arc<dyn SearchProvider>>) {
        let mut map = self.virtual_providers.write().unwrap();
        map.clear();
        for p in providers {
            map.insert(p.provider_key(), p);
        }
    }

    /// List all available search providers (dedicated + virtual).
    pub fn list(&self) -> Vec<Arc<dyn SearchProvider>> {
        let dedicated = self.dedicated.read().unwrap();
        let virtual_p = self.virtual_providers.read().unwrap();
        dedicated
            .values()
            .chain(virtual_p.values())
            .cloned()
            .collect()
    }

    /// Look up a provider by its key.
    pub fn get(&self, key: &str) -> Option<Arc<dyn SearchProvider>> {
        self.dedicated
            .read()
            .unwrap()
            .get(key)
            .cloned()
            .or_else(|| self.virtual_providers.read().unwrap().get(key).cloned())
    }

    /// Search using a specific provider by key.
    pub async fn search(
        &self,
        provider_key: &str,
        query: SearchQuery,
    ) -> Result<Vec<SearchResult>, SearchError> {
        let provider = self
            .get(provider_key)
            .ok_or_else(|| SearchError::NotConfigured(provider_key.to_string()))?;
        provider.search(query).await
    }
}
