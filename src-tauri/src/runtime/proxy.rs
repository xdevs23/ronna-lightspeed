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
            "lsp.completions" => {
                let file = params["file"].as_str().ok_or("lsp.completions: missing 'file' param")?;
                let line = params["line"].as_u64().ok_or("lsp.completions: missing 'line' param")? as u32;
                let character = params["character"].as_u64().ok_or("lsp.completions: missing 'character' param")? as u32;
                
                lsp.completions(PathBuf::from(file).as_path(), line, character)
                    .await
                    .map(|items| serde_json::to_value(items).unwrap_or(Value::Null))
                    .map_err(|e| format!("lsp.completions: {e}"))
            }

            "lsp.definition" => {
                let file = params["file"].as_str().ok_or("lsp.definition: missing 'file' param")?;
                let line = params["line"].as_u64().ok_or("lsp.definition: missing 'line' param")? as u32;
                let character = params["character"].as_u64().ok_or("lsp.definition: missing 'character' param")? as u32;
                
                lsp.definition(PathBuf::from(file).as_path(), line, character)
                    .await
                    .map(|loc| serde_json::to_value(loc).unwrap_or(Value::Null))
                    .map_err(|e| format!("lsp.definition: {e}"))
            }

            "lsp.hover" => {
                let file = params["file"].as_str().ok_or("lsp.hover: missing 'file' param")?;
                let line = params["line"].as_u64().ok_or("lsp.hover: missing 'line' param")? as u32;
                let character = params["character"].as_u64().ok_or("lsp.hover: missing 'character' param")? as u32;
                
                lsp.hover(PathBuf::from(file).as_path(), line, character)
                    .await
                    .map(|content| serde_json::to_value(content).unwrap_or(Value::Null))
                    .map_err(|e| format!("lsp.hover: {e}"))
            }

            "lsp.references" => {
                let file = params["file"].as_str().ok_or("lsp.references: missing 'file' param")?;
                let line = params["line"].as_u64().ok_or("lsp.references: missing 'line' param")? as u32;
                let character = params["character"].as_u64().ok_or("lsp.references: missing 'character' param")? as u32;
                
                lsp.references(PathBuf::from(file).as_path(), line, character)
                    .await
                    .map(|locs| serde_json::to_value(locs).unwrap_or(Value::Null))
                    .map_err(|e| format!("lsp.references: {e}"))
            }

            "lsp.signature" => {
                let file = params["file"].as_str().ok_or("lsp.signature: missing 'file' param")?;
                let line = params["line"].as_u64().ok_or("lsp.signature: missing 'line' param")? as u32;
                let character = params["character"].as_u64().ok_or("lsp.signature: missing 'character' param")? as u32;
                
                lsp.signature(PathBuf::from(file).as_path(), line, character)
                    .await
                    .map(|sig| serde_json::to_value(sig).unwrap_or(Value::Null))
                    .map_err(|e| format!("lsp.signature: {e}"))
            }

            "lsp.documentSymbols" => {
                let file = params["file"].as_str().ok_or("lsp.documentSymbols: missing 'file' param")?;
                
                lsp.document_symbols(PathBuf::from(file).as_path())
                    .await
                    .map(|symbols| serde_json::to_value(symbols).unwrap_or(Value::Null))
                    .map_err(|e| format!("lsp.documentSymbols: {e}"))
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
