use serde_json::Value;
use tracing::{info, warn};

use crate::store::Store;

/// Trait for handling proxy requests from Deno.
#[async_trait::async_trait]
pub trait ProxyHandler: Send + Sync {
    async fn handle(&self, method: &str, params: Value) -> Result<Value, String>;
}

/// Routes proxy requests to the appropriate Rust subsystem.
pub struct AppProxyHandler<'a> {
    store: &'a Store,
    conversation_id: i64,
}

impl<'a> AppProxyHandler<'a> {
    pub fn new(store: &'a Store, conversation_id: i64) -> Self {
        Self {
            store,
            conversation_id,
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
                warn!(method, "lsp proxy not yet implemented");
                Err(format!("{method} not yet implemented"))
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
