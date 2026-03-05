use std::path::PathBuf;
use std::sync::Arc;

use serde_json::Value;
use tokio::sync::Mutex;
use tracing::{info, warn};

use crate::store::Store;

use super::lsp::LspManager;

#[async_trait::async_trait]
pub trait ProxyHandler: Send + Sync {
    async fn handle(&self, method: &str, params: Value) -> Result<Value, String>;
}

#[derive(Clone)]
pub struct LspSdkHandler {
    manager: Arc<Mutex<LspManager>>,
}

impl LspSdkHandler {
    pub fn new(workspace: PathBuf) -> Self {
        Self {
            manager: Arc::new(Mutex::new(LspManager::new(workspace))),
        }
    }

    pub async fn handle(&self, method: &str, params: Value) -> Result<Value, String> {
        let mut lsp = self.manager.lock().await;
        
        match method {
            "lsp.inspect" => {
                let name = params["name"].as_str().ok_or("lsp.inspect: missing 'name' param")?;
                lsp.inspect(name)
                    .await
                    .map(|result| serde_json::to_value(result).unwrap_or(Value::Null))
                    .map_err(|e| format!("lsp.inspect: {e}"))
            }

            _ => Err(format!("unknown lsp method: {method}")),
        }
    }
}

pub struct AppProxyHandler<'a> {
    store: &'a Store,
    conversation_id: i64,
    lsp: LspSdkHandler,
}

impl<'a> AppProxyHandler<'a> {
    pub fn new(store: &'a Store, conversation_id: i64, lsp: LspSdkHandler) -> Self {
        Self {
            store,
            conversation_id,
            lsp,
        }
    }
}

#[async_trait::async_trait]
impl ProxyHandler for AppProxyHandler<'_> {
    async fn handle(&self, method: &str, params: Value) -> Result<Value, String> {
        info!(method, "proxy request");

        match method {
            "store.get" => {
                let key = params["key"]
                    .as_str()
                    .ok_or("store.get: missing 'key' param")?;
                self.store
                    .agent_store_get(self.conversation_id, key.to_string())
                    .await
                    .map(|v| v.unwrap_or(Value::Null))
                    .map_err(|e| e.to_string())
            }

            "store.set" => {
                let key = params["key"]
                    .as_str()
                    .ok_or("store.set: missing 'key' param")?;
                let value = params["value"].clone();
                self.store
                    .agent_store_set(self.conversation_id, key.to_string(), value)
                    .await
                    .map(|_| Value::Null)
                    .map_err(|e| e.to_string())
            }

            "store.delete" => {
                let key = params["key"]
                    .as_str()
                    .ok_or("store.delete: missing 'key' param")?;
                self.store
                    .agent_store_delete(self.conversation_id, key.to_string())
                    .await
                    .map(|_| Value::Null)
                    .map_err(|e| e.to_string())
            }

            "store.list" => self
                .store
                .agent_store_list(self.conversation_id)
                .await
                .map(|entries| {
                    Value::Object(
                        entries
                            .into_iter()
                            .collect::<serde_json::Map<String, Value>>(),
                    )
                })
                .map_err(|e| e.to_string()),

            method if method.starts_with("lsp.") => {
                self.lsp.handle(method, params).await
            }

            method if method.starts_with("agent.") => {
                warn!(method, "agent proxy not yet implemented");
                Err(format!("{method} not yet implemented"))
            }

            _ => {
                warn!(method, "unknown proxy method");
                Err(format!("unknown proxy method: {method}"))
            }
        }
    }
}
