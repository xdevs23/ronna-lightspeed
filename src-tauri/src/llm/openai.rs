use std::future::Future;
use std::pin::Pin;

use eventsource_stream::Eventsource;
use futures::stream::{self, StreamExt};
use reqwest::Client;
use reqwest::header::{HeaderMap, HeaderValue};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tracing::{debug, info, warn};

use crate::store::StoreError;

use super::LlmProvider;
use super::provider_module::{self, ProviderModule, StreamContext, StreamOutput};
use super::types::*;

const DEFAULT_BASE_URL: &str = "https://api.openai.com/v1";
const OPENROUTER_BASE_URL: &str = "https://openrouter.ai/api/v1";
const SSE_DONE: &str = "[DONE]";

pub struct OpenAiProvider {
    client: Client,
    api_key: String,
    base_url: String,
    extra_headers: HeaderMap,
}

fn retry_after(response: &reqwest::Response) -> Option<u64> {
    response
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok())
}

impl OpenAiProvider {
    pub fn new(api_key: String, base_url: Option<String>) -> Self {
        Self::with_headers(api_key, base_url, DEFAULT_BASE_URL, HeaderMap::new())
    }

    pub fn openrouter(api_key: String, base_url: Option<String>) -> Self {
        let mut headers = HeaderMap::new();
        headers.insert("HTTP-Referer", HeaderValue::from_static("https://ronna-lightspeed.dev"));
        headers.insert("X-Title", HeaderValue::from_static("Ronna Lightspeed"));
        Self::with_headers(api_key, base_url, OPENROUTER_BASE_URL, headers)
    }

    fn with_headers(
        api_key: String,
        base_url: Option<String>,
        default_base: &str,
        extra_headers: HeaderMap,
    ) -> Self {
        Self {
            client: crate::http::client(),
            api_key,
            base_url: base_url.unwrap_or_else(|| default_base.to_string()),
            extra_headers,
        }
    }

    fn endpoint(&self) -> String {
        format!("{}/chat/completions", self.base_url)
    }

    fn build_request_body(&self, request: &CompletionRequest, stream: bool) -> WireRequest {
        let messages = self.convert_messages(&request.messages);

        let tools: Vec<WireTool> = request
            .tools
            .iter()
            .map(|t| WireTool {
                r#type: "function".to_string(),
                function: WireFunction {
                    name: t.name.clone(),
                    description: t.description.clone(),
                    parameters: t.parameters.clone(),
                },
            })
            .collect();

        WireRequest {
            model: request.model.clone(),
            max_tokens: request.max_tokens,
            messages,
            tools: if tools.is_empty() { None } else { Some(tools) },
            temperature: request.temperature,
            stream,
        }
    }

    fn convert_messages(&self, messages: &[Message]) -> Vec<WireMessage> {
        let mut wire_messages = Vec::new();

        for msg in messages {
            match &msg.content {
                MessageContent::Text(text) => {
                    let role = match msg.role {
                        Role::System => "system",
                        Role::User => "user",
                        Role::Assistant => "assistant",
                    };
                    wire_messages.push(WireMessage {
                        role: role.to_string(),
                        content: Some(text.clone()),
                        tool_calls: None,
                        tool_call_id: None,
                    });
                }
                MessageContent::Parts(parts) => {
                    let mut text_parts = Vec::new();
                    let mut tool_calls = Vec::new();
                    let mut tool_results = Vec::new();

                    for part in parts {
                        match part {
                            ContentPart::Text { text } => text_parts.push(text.clone()),
                            ContentPart::ToolUse { id, name, input } => {
                                tool_calls.push(WireToolCall {
                                    id: id.clone(),
                                    r#type: "function".to_string(),
                                    function: WireToolCallFunction {
                                        name: name.clone(),
                                        arguments: serde_json::to_string(input)
                                            .unwrap_or_default(),
                                    },
                                });
                            }
                            ContentPart::ToolResult {
                                tool_use_id,
                                content,
                            } => {
                                tool_results.push((tool_use_id.clone(), content.clone()));
                            }
                        }
                    }

                    if !text_parts.is_empty() || !tool_calls.is_empty() {
                        wire_messages.push(WireMessage {
                            role: "assistant".to_string(),
                            content: if text_parts.is_empty() {
                                None
                            } else {
                                Some(text_parts.join("\n"))
                            },
                            tool_calls: if tool_calls.is_empty() {
                                None
                            } else {
                                Some(tool_calls)
                            },
                            tool_call_id: None,
                        });
                    }

                    for (tool_call_id, content) in tool_results {
                        wire_messages.push(WireMessage {
                            role: "tool".to_string(),
                            content: Some(content),
                            tool_calls: None,
                            tool_call_id: Some(tool_call_id),
                        });
                    }
                }
            }
        }

        wire_messages
    }

}

impl OpenAiProvider {
    fn is_openrouter(&self) -> bool {
        self.base_url.contains("openrouter.ai")
    }

    fn resolve_vendor(&self, model_id: &str) -> String {
        if self.is_openrouter() {
            model_id
                .split('/')
                .next()
                .map(|prefix| {
                    let mut chars = prefix.chars();
                    match chars.next() {
                        Some(c) => c.to_uppercase().to_string() + chars.as_str(),
                        None => prefix.to_string(),
                    }
                })
                .unwrap_or_else(|| "Unknown".to_string())
        } else if self.base_url == DEFAULT_BASE_URL {
            "OpenAI".to_string()
        } else {
            "OpenAI (custom)".to_string()
        }
    }
}

impl LlmProvider for OpenAiProvider {
    async fn list_models(&self) -> Result<Vec<ModelInfo>, LlmError> {
        let url = format!("{}/models", self.base_url);
        info!(url, "fetching model list");

        let response = self
            .client
            .get(&url)
            .bearer_auth(&self.api_key)
            .headers(self.extra_headers.clone())
            .send()
            .await?;

        if !response.status().is_success() {
            let status = response.status().as_u16();
            if status == 429 {
                return Err(LlmError::RateLimited {
                    retry_after_secs: retry_after(&response),
                });
            }
            let text = response.text().await.unwrap_or_default();
            warn!(status, body = %text, "list_models failed");
            return Err(LlmError::Api {
                status,
                message: text,
            });
        }

        let wire: WireModelsResponse = response.json().await?;
        let mut models: Vec<ModelInfo> = wire
            .data
            .into_iter()
            .map(|m| {
                let vendor = self.resolve_vendor(&m.id);
                ModelInfo {
                    name: m.name.unwrap_or_else(|| m.id.clone()),
                    id: m.id,
                    vendor,
                }
            })
            .collect();
        models.sort_by(|a, b| a.name.cmp(&b.name));
        info!(count = models.len(), "fetched models");
        Ok(models)
    }

    async fn stream(
        &self,
        request: CompletionRequest,
    ) -> Result<EventStream, LlmError> {
        let msg_count = request.messages.len();
        info!(
            model = %request.model,
            messages = msg_count,
            "openai stream request"
        );
        debug!(body = ?serde_json::to_string(&request.messages), "request messages");

        let body = self.build_request_body(&request, true);
        let client = self.client.clone();
        let api_key = self.api_key.clone();
        let endpoint = self.endpoint();
        let headers = self.extra_headers.clone();

        type Inner = EventStream; // Pin<Box<dyn Stream<Item = Result<StreamEvent, LlmError>> + Send>>

        enum Phase {
            Init(Client, String, String, HeaderMap, WireRequest),
            Streaming(Inner),
        }

        let lazy = stream::unfold(
            Phase::Init(client, api_key, endpoint, headers, body),
            |phase| async move {
                match phase {
                    Phase::Init(client, api_key, endpoint, headers, body) => {
                        let result = client
                            .post(&endpoint)
                            .bearer_auth(&api_key)
                            .headers(headers)
                            .json(&body)
                            .send()
                            .await;

                        let response = match result {
                            Ok(r) => r,
                            Err(e) => {
                                warn!(error = %e, "openai stream failed");
                                let empty = Box::pin(stream::empty()) as Inner;
                                return Some((Err(LlmError::Http(e)), Phase::Streaming(empty)));
                            }
                        };

                        if !response.status().is_success() {
                            let status = response.status().as_u16();
                            if status == 429 {
                                let empty: Inner = Box::pin(stream::empty());
                                return Some((
                                    Err(LlmError::RateLimited {
                                        retry_after_secs: retry_after(&response),
                                    }),
                                    Phase::Streaming(empty),
                                ));
                            }
                            let text = response.text().await.unwrap_or_default();
                            warn!(status, body = %text, "openai stream failed");
                            let empty: Inner = Box::pin(stream::empty());
                            return Some((
                                Err(LlmError::Api { status, message: text }),
                                Phase::Streaming(empty),
                            ));
                        }

                        info!("openai stream connected");
                        
                        // Buffer for tool events - they're emitted after MessageEnd
                        let tool_buffer: Vec<StreamEvent> = Vec::new();
                        
                        let sse = response.bytes_stream().eventsource()
                            .scan(tool_buffer, |buffer, result| {
                                let events: Vec<Result<StreamEvent, LlmError>> = match result {
                                    Ok(event) if event.data == SSE_DONE => {
                                        // Drain any remaining tool events at stream end
                                        buffer.drain(..).map(Ok).collect()
                                    }
                                    Ok(event) => {
                                        parse_sse_chunk(&event.data, buffer)
                                    }
                                    Err(e) => {
                                        warn!("SSE stream error: {e}");
                                        vec![Err(LlmError::Stream(e.to_string()))]
                                    }
                                };
                                futures::future::ready(Some(events))
                            })
                            .flat_map(|events| {
                                stream::iter(events)
                            });

                        Some((Ok(StreamEvent::Connected), Phase::Streaming(Box::pin(sse))))
                    }
                    Phase::Streaming(mut inner) => {
                        inner.next().await.map(|event| (event, Phase::Streaming(inner)))
                    }
                }
            },
        );

        Ok(Box::pin(lazy))
    }
}

fn parse_sse_chunk(data: &str, tool_buffer: &mut Vec<StreamEvent>) -> Vec<Result<StreamEvent, LlmError>> {
    let value: Value = match serde_json::from_str(data) {
        Ok(v) => v,
        Err(_) => return vec![],
    };

    let choice = match value["choices"].get(0) {
        Some(c) => c,
        None => return vec![],
    };
    let delta = &choice["delta"];

    // Text content passes through immediately
    if let Some(content) = delta["content"].as_str()
        && !content.is_empty()
    {
        return vec![Ok(StreamEvent::TextDelta {
            text: content.to_string(),
        })];
    }

    // Tool calls are buffered until MessageEnd
    if let Some(tool_calls) = delta["tool_calls"].as_array() {
        for tc in tool_calls {
            debug!(tool_call = ?tc, "openai tool_call chunk");
            if let Some(name) = tc["function"]["name"].as_str() {
                let id = tc["id"].as_str().unwrap_or("").to_string();
                tool_buffer.push(StreamEvent::ToolUseStart {
                    id,
                    name: name.to_string(),
                });
            }
            if let Some(args) = tc["function"]["arguments"].as_str()
                && !args.is_empty()
            {
                tool_buffer.push(StreamEvent::ToolUseInputDelta {
                    json: args.to_string(),
                });
            }
        }
        return vec![];
    }

    // Finish reason: emit MessageEnd first, then buffered tool events
    if let Some(reason) = choice["finish_reason"].as_str() {
        let stop_reason = match reason {
            "tool_calls" => StopReason::ToolUse,
            "length" => StopReason::MaxTokens,
            _ => StopReason::EndTurn,
        };

        let mut events = vec![Ok(StreamEvent::MessageEnd {
            usage: Usage::default(),
            stop_reason,
        })];

        // Emit buffered tool events after MessageEnd
        for event in tool_buffer.drain(..) {
            events.push(Ok(event));
        }

        // Emit ToolUseEnd if this was a tool_use stop
        if reason == "tool_calls" {
            events.push(Ok(StreamEvent::ToolUseEnd));
        }

        return events;
    }

    vec![]
}

// --- Wire types for OpenAI API serialization ---

#[derive(Serialize)]
struct WireRequest {
    model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_tokens: Option<u32>,
    messages: Vec<WireMessage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<Vec<WireTool>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f32>,
    stream: bool,
}

#[derive(Serialize)]
struct WireMessage {
    role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_calls: Option<Vec<WireToolCall>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_call_id: Option<String>,
}

#[derive(Serialize)]
struct WireTool {
    r#type: String,
    function: WireFunction,
}

#[derive(Serialize)]
struct WireFunction {
    name: String,
    description: String,
    parameters: Value,
}

#[derive(Serialize, Deserialize)]
struct WireToolCall {
    id: String,
    r#type: String,
    function: WireToolCallFunction,
}

#[derive(Serialize, Deserialize)]
struct WireToolCallFunction {
    name: String,
    arguments: String,
}

#[derive(Deserialize)]
struct WireModelsResponse {
    data: Vec<WireModel>,
}

#[derive(Deserialize)]
struct WireModel {
    id: String,
    name: Option<String>,
}

// --- ProviderModule implementations ---

// --- OpenAI ---

pub struct OpenAiModule {
    store: super::http_store::HttpProviderStore,
}

impl OpenAiModule {
    pub async fn new(tx: crate::store::StoreTx) -> Self {
        let store = super::http_store::HttpProviderStore::new(tx, "openai", "provider_openai")
            .await
            .expect("openai domain migration failed");
        Self { store }
    }
}

impl ProviderModule for OpenAiModule {
    fn type_id(&self) -> &'static str {
        "openai"
    }

    fn display_name(&self) -> &'static str {
        "OpenAI"
    }

    fn description(&self) -> &'static str {
        "GPT, o-series, or any compatible API"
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

    fn bind(&self, _conversation_id: i64, _provider_id: String, config: serde_json::Value) -> (ProviderTx, ProviderRx) {
        let (req_tx, req_rx) = tokio::sync::mpsc::unbounded_channel();
        let (resp_tx, resp_rx) = tokio::sync::mpsc::unbounded_channel();

        let api_key = config["api_key"].as_str().unwrap_or("").to_string();
        let base_url = config["base_url"].as_str().map(String::from);

        tokio::spawn(provider_module::run_http_bind_loop(
            req_rx,
            resp_tx,
            move |blocks, selector, tools| {
                let model = match selector {
                    super::types::ModelSelector::Specific(m) => m,
                    // TODO: get the correct model dynamically
                    super::types::ModelSelector::Lightweight => "gpt-5-nano".into(),
                };
                let provider = OpenAiProvider::new(api_key.clone(), base_url.clone());
                let request = CompletionRequest {
                    model,
                    messages: super::render::blocks_to_messages(&blocks),
                    tools,
                    max_tokens: None,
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
                .ok_or_else(|| LlmError::MissingKey("openai".into()))?
                .to_string();
            let base_url = ctx.config["base_url"].as_str().map(String::from);

            let provider = OpenAiProvider::new(api_key, base_url);
            let request = CompletionRequest {
                model: ctx.model,
                messages: super::render::blocks_to_messages(&ctx.blocks),
                tools: ctx.tools.clone(),
                max_tokens: None,
                temperature: None,
                stream: true,
            };

            let events = provider.stream(request).await?;
            Ok(StreamOutput {
                events,
            })
        })
    }

    fn list_models(
        &self,
        config: Value,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<ModelInfo>, LlmError>> + Send + '_>> {
        Box::pin(async move {
            let api_key = config["api_key"]
                .as_str()
                .ok_or_else(|| LlmError::MissingKey("openai".into()))?
                .to_string();
            let base_url = config["base_url"].as_str().map(String::from);

            let provider = OpenAiProvider::new(api_key, base_url);
            provider.list_models().await
        })
    }
}

// --- OpenRouter ---

pub struct OpenRouterModule {
    store: super::http_store::HttpProviderStore,
}

impl OpenRouterModule {
    pub async fn new(tx: crate::store::StoreTx) -> Self {
        let store = super::http_store::HttpProviderStore::new(tx, "openrouter", "provider_openrouter")
            .await
            .expect("openrouter domain migration failed");
        Self { store }
    }
}

impl ProviderModule for OpenRouterModule {
    fn type_id(&self) -> &'static str {
        "openrouter"
    }

    fn search_provider(
        &self,
        provider_id: &str,
        config: &serde_json::Value,
    ) -> Option<std::sync::Arc<dyn crate::search::SearchProvider>> {
        let api_key = config["api_key"].as_str()?.to_string();
        let model = config["search_model"].as_str().map(String::from);
        Some(crate::search::openrouter::OpenRouterSearchProvider::new(
            provider_id,
            api_key,
            model,
        ))
    }

    fn display_name(&self) -> &'static str {
        "OpenRouter"
    }

    fn description(&self) -> &'static str {
        "Unified access to hundreds of models"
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

    fn bind(&self, _conversation_id: i64, _provider_id: String, config: serde_json::Value) -> (ProviderTx, ProviderRx) {
        let (req_tx, req_rx) = tokio::sync::mpsc::unbounded_channel();
        let (resp_tx, resp_rx) = tokio::sync::mpsc::unbounded_channel();

        let api_key = config["api_key"].as_str().unwrap_or("").to_string();
        let base_url = config["base_url"].as_str().map(String::from);

        tokio::spawn(provider_module::run_http_bind_loop(
            req_rx,
            resp_tx,
            move |blocks, selector, tools| {
                let model = match selector {
                    super::types::ModelSelector::Specific(m) => m,
                    // TODO: get the correct model dynamically
                    super::types::ModelSelector::Lightweight => "google/gemini-2.0-flash-001".into(),
                };
                let provider = OpenAiProvider::openrouter(api_key.clone(), base_url.clone());
                let request = CompletionRequest {
                    model,
                    messages: super::render::blocks_to_messages(&blocks),
                    tools,
                    max_tokens: None,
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
                .ok_or_else(|| LlmError::MissingKey("openrouter".into()))?
                .to_string();
            let base_url = ctx.config["base_url"].as_str().map(String::from);

            let provider = OpenAiProvider::openrouter(api_key, base_url);
            let request = CompletionRequest {
                model: ctx.model,
                messages: super::render::blocks_to_messages(&ctx.blocks),
                tools: ctx.tools.clone(),
                max_tokens: None,
                temperature: None,
                stream: true,
            };

            let events = provider.stream(request).await?;
            Ok(StreamOutput {
                events,
            })
        })
    }

    fn list_models(
        &self,
        config: Value,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<ModelInfo>, LlmError>> + Send + '_>> {
        Box::pin(async move {
            let api_key = config["api_key"]
                .as_str()
                .ok_or_else(|| LlmError::MissingKey("openrouter".into()))?
                .to_string();
            let base_url = config["base_url"].as_str().map(String::from);

            let provider = OpenAiProvider::openrouter(api_key, base_url);
            provider.list_models().await
        })
    }
}
