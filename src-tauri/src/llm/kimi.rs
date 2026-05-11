use std::future::Future;
use std::pin::Pin;

use serde_json::Value;
use tracing::info;

use crate::store::StoreError;

use super::provider_module::{self, ProviderModule, StreamContext, StreamOutput};
use super::types::*;
use super::LlmProvider;

const DEFAULT_BASE_URL: &str = "https://api.kimi.com/coding";

/// Normalize a Kimi base URL so our AnthropicProvider (which appends `/v1/messages`)
/// produces the correct final path.  If the user passes the canonical
/// `https://api.kimi.com/coding/v1`, strip the trailing `/v1` so we don't double it.
fn normalize_base_url(url: &str) -> String {
    let trimmed = url.trim_end_matches('/');
    if trimmed.ends_with("/v1") {
        trimmed[..trimmed.len() - 3].to_string()
    } else {
        trimmed.to_string()
    }
}

pub struct KimiModule {
    store: super::http_store::HttpProviderStore,
}

impl KimiModule {
    pub async fn new(tx: crate::store::StoreTx) -> Self {
        let store = super::http_store::HttpProviderStore::new(tx, "kimi-for-coding", "provider_kimi")
            .await
            .expect("kimi domain migration failed");
        Self { store }
    }
}

impl ProviderModule for KimiModule {
    fn type_id(&self) -> &'static str {
        "kimi-for-coding"
    }

    fn display_name(&self) -> &'static str {
        "Kimi for Coding"
    }

    fn description(&self) -> &'static str {
        "Kimi K2 models via Anthropic-compatible API"
    }

    fn get_config(&self, provider_id: String) -> Pin<Box<dyn Future<Output = Result<Option<Value>, StoreError>> + Send + '_>> {
        Box::pin(async move {
            let config = self.store.get_config(provider_id).await?;
            Ok(config.map(|c| serde_json::to_value(c).unwrap()))
        })
    }

    fn save_config(&self, provider_id: String, config: Value) -> Pin<Box<dyn Future<Output = Result<(), StoreError>> + Send + '_>> {
        Box::pin(async move {
            let typed: super::http_store::HttpProviderConfig = serde_json::from_value(config)
                .map_err(|e| StoreError::Other(e.to_string()))?;
            self.store.save_config(provider_id, typed).await
        })
    }

    fn delete_config(&self, provider_id: String) -> Pin<Box<dyn Future<Output = Result<(), StoreError>> + Send + '_>> {
        Box::pin(async move { self.store.delete_config(provider_id).await })
    }

    fn summary(&self, provider_id: String) -> Pin<Box<dyn Future<Output = Result<Option<String>, StoreError>> + Send + '_>> {
        Box::pin(async move { self.store.summary(provider_id).await })
    }

    fn bind(&self, _conversation_id: i64, config: serde_json::Value) -> (ProviderTx, ProviderRx) {
        let (req_tx, req_rx) = tokio::sync::mpsc::unbounded_channel();
        let (resp_tx, resp_rx) = tokio::sync::mpsc::unbounded_channel();

        let api_key = config["api_key"].as_str().unwrap_or("").to_string();
        let base_url = config["base_url"]
            .as_str()
            .map(normalize_base_url)
            .unwrap_or_else(|| DEFAULT_BASE_URL.to_string());

        info!(base_url = %base_url, "kimi provider bound");

        tokio::spawn(provider_module::run_http_bind_loop(
            req_rx,
            resp_tx,
            move |blocks, selector, tools| {
                let model = match selector {
                    super::types::ModelSelector::Specific(m) => m,
                    super::types::ModelSelector::Lightweight => "kimi-k2-thinking".into(),
                };
                let provider = super::anthropic::AnthropicProvider::new(
                    api_key.clone(),
                    Some(base_url.clone()),
                );
                let request = CompletionRequest {
                    model,
                    messages: super::render::blocks_to_messages(&blocks),
                    tools,
                    max_tokens: Some(u32::MAX),
                    temperature: None,
                    stream: true,
                };
                async move { provider.stream(request).await }
            },
        ));

        (req_tx, resp_rx)
    }

    fn stream(
        &self,
        ctx: StreamContext,
    ) -> Pin<Box<dyn Future<Output = Result<StreamOutput, LlmError>> + Send + '_>> {
        Box::pin(async move {
            let api_key = ctx.config["api_key"]
                .as_str()
                .ok_or_else(|| LlmError::MissingKey("kimi-for-coding".into()))?
                .to_string();
            let base_url = ctx.config["base_url"]
                .as_str()
                .map(normalize_base_url)
                .unwrap_or_else(|| DEFAULT_BASE_URL.to_string());

            let provider = super::anthropic::AnthropicProvider::new(api_key, Some(base_url));
            let request = CompletionRequest {
                model: ctx.model,
                messages: super::render::blocks_to_messages(&ctx.blocks),
                tools: ctx.tools,
                max_tokens: Some(u32::MAX),
                temperature: None,
                stream: true,
            };

            let events = provider.stream(request).await?;
            Ok(StreamOutput { events })
        })
    }

    fn list_models(
        &self,
        _config: Value,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<ModelInfo>, LlmError>> + Send + '_>> {
        Box::pin(async move {
            match fetch_models_dev().await {
                Ok(models) => Ok(models),
                Err(e) => {
                    tracing::warn!(error = %e, "models.dev fetch failed, using static fallback");
                    Ok(static_kimi_models())
                }
            }
        })
    }
}

async fn fetch_models_dev() -> Result<Vec<ModelInfo>, LlmError> {
    let client = crate::http::client();
    let response = client
        .get("https://models.dev/api.json")
        .send()
        .await?;

    if !response.status().is_success() {
        let status = response.status().as_u16();
        let text = response.text().await.unwrap_or_default();
        return Err(LlmError::Api { status, message: text });
    }

    let body: Value = response.json().await?;
    let provider = body
        .get("kimi-for-coding")
        .and_then(|p| p.get("models"))
        .and_then(|m| m.as_object())
        .ok_or_else(|| LlmError::Config("kimi-for-coding not found in models.dev".into()))?;

    let mut models: Vec<ModelInfo> = provider
        .values()
        .filter_map(|m| {
            let id = m.get("id")?.as_str()?;
            let name = m.get("name")?.as_str().unwrap_or(id);
            Some(ModelInfo {
                id: id.to_string(),
                name: name.to_string(),
                vendor: "Kimi".to_string(),
            })
        })
        .collect();

    models.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(models)
}

fn static_kimi_models() -> Vec<ModelInfo> {
    vec![
        ModelInfo {
            id: "kimi-k2-thinking".into(),
            name: "Kimi K2 Thinking".into(),
            vendor: "Kimi".into(),
        },
        ModelInfo {
            id: "k2p5".into(),
            name: "Kimi K2.5".into(),
            vendor: "Kimi".into(),
        },
        ModelInfo {
            id: "kimi-k2.6".into(),
            name: "Kimi K2.6".into(),
            vendor: "Kimi".into(),
        },
    ]
}
