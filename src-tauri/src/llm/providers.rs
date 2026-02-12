use std::path::PathBuf;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProviderType {
    Openai,
    Anthropic,
    Openrouter,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelProvider {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub provider_type: ProviderType,
    pub api_key: String,
    pub base_url: Option<String>,
}

pub struct ProviderStore {
    providers: Mutex<Vec<ModelProvider>>,
    path: PathBuf,
}

impl ProviderStore {
    pub fn load(config_dir: &PathBuf) -> Self {
        let path = config_dir.join("providers.json");

        let providers = if path.exists() {
            std::fs::read_to_string(&path)
                .ok()
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        tracing::info!(count = providers.len(), "loaded providers");

        Self {
            providers: Mutex::new(providers),
            path,
        }
    }

    pub fn list(&self) -> Vec<ModelProvider> {
        self.providers.lock().unwrap().clone()
    }

    pub fn save(&self, provider: ModelProvider) {
        let mut providers = self.providers.lock().unwrap();

        if let Some(existing) = providers.iter_mut().find(|p| p.id == provider.id) {
            *existing = provider;
        } else {
            providers.push(provider);
        }

        self.persist(&providers);
    }

    pub fn delete(&self, id: &str) {
        let mut providers = self.providers.lock().unwrap();
        providers.retain(|p| p.id != id);
        self.persist(&providers);
    }

    fn persist(&self, providers: &[ModelProvider]) {
        let json = serde_json::to_string_pretty(providers)
            .expect("ModelProvider serialization is infallible");
        if let Err(e) = std::fs::write(&self.path, json) {
            tracing::error!(error = %e, "failed to write providers.json");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serde_roundtrip() {
        let provider = ModelProvider {
            id: "abc-123".into(),
            name: "My Anthropic".into(),
            provider_type: ProviderType::Anthropic,
            api_key: "sk-ant-test".into(),
            base_url: None,
        };

        let json = serde_json::to_string(&provider).unwrap();
        assert!(json.contains(r#""type":"anthropic"#));

        let parsed: ModelProvider = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.provider_type, ProviderType::Anthropic);
        assert_eq!(parsed.name, "My Anthropic");
    }

    #[test]
    fn persist_and_reload() {
        let dir = tempfile::tempdir().unwrap();
        let store = ProviderStore::load(&dir.path().to_path_buf());

        store.save(ModelProvider {
            id: "1".into(),
            name: "Test".into(),
            provider_type: ProviderType::Openai,
            api_key: "sk-test".into(),
            base_url: None,
        });

        assert_eq!(store.list().len(), 1);

        let store2 = ProviderStore::load(&dir.path().to_path_buf());
        assert_eq!(store2.list().len(), 1);
        assert_eq!(store2.list()[0].name, "Test");
    }

    #[test]
    fn update_existing() {
        let dir = tempfile::tempdir().unwrap();
        let store = ProviderStore::load(&dir.path().to_path_buf());

        store.save(ModelProvider {
            id: "1".into(),
            name: "Original".into(),
            provider_type: ProviderType::Openai,
            api_key: "sk-old".into(),
            base_url: None,
        });

        store.save(ModelProvider {
            id: "1".into(),
            name: "Updated".into(),
            provider_type: ProviderType::Anthropic,
            api_key: "sk-new".into(),
            base_url: Some("https://custom.api".into()),
        });

        let list = store.list();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "Updated");
        assert_eq!(list[0].provider_type, ProviderType::Anthropic);
    }

    #[test]
    fn delete_provider() {
        let dir = tempfile::tempdir().unwrap();
        let store = ProviderStore::load(&dir.path().to_path_buf());

        store.save(ModelProvider {
            id: "1".into(),
            name: "Keep".into(),
            provider_type: ProviderType::Openai,
            api_key: "sk-1".into(),
            base_url: None,
        });

        store.save(ModelProvider {
            id: "2".into(),
            name: "Delete".into(),
            provider_type: ProviderType::Anthropic,
            api_key: "sk-2".into(),
            base_url: None,
        });

        store.delete("2");

        let list = store.list();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, "1");
    }
}
