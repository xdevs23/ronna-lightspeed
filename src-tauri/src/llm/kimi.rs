use std::env;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;

use eventsource_stream::Eventsource;
use futures::stream::{self, StreamExt};
use reqwest::Client;
use reqwest::header::{HeaderMap, HeaderValue};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tracing::{info, warn};

use crate::store::StoreError;

use super::LlmProvider;
use super::provider_module::{self, ProviderModule, StreamContext, StreamOutput};
use super::types::*;

const KIMI_CLI_VERSION: &str = "1.41.0";
const USER_AGENT: &str = "KimiCLI/1.41.0";
const DEFAULT_BASE_URL: &str = "https://api.kimi.com/coding/v1";
const SSE_DONE: &str = "[DONE]";

// ─── Kimi-specific request body fields ───────────────────────────────────────

#[derive(Debug, Clone, Serialize)]
pub(crate) struct KimiThinking {
    r#type: String,
}

// ─── KimiProvider ────────────────────────────────────────────────────────────

pub(crate) struct KimiProvider {
    client: Client,
    api_key: String,
    base_url: String,
    headers: HeaderMap,
    prompt_cache_key: Option<String>,
    thinking: Option<KimiThinking>,
    reasoning_effort: Option<String>,
}

impl KimiProvider {
    pub fn new(api_key: String, base_url: Option<String>) -> Self {
        let base_url = base_url.unwrap_or_else(|| DEFAULT_BASE_URL.to_string());
        let headers = build_kimi_headers();
        Self {
            client: crate::http::client(),
            api_key,
            base_url,
            headers,
            prompt_cache_key: None,
            thinking: None,
            reasoning_effort: None,
        }
    }

    pub fn with_conversation_id(mut self, conversation_id: i64) -> Self {
        self.prompt_cache_key = Some(conversation_id.to_string());
        self
    }

    pub fn with_thinking(mut self, thinking: Option<KimiThinking>) -> Self {
        self.thinking = thinking;
        self
    }

    pub fn with_reasoning_effort(mut self, effort: Option<String>) -> Self {
        self.reasoning_effort = effort;
        self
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
            prompt_cache_key: self.prompt_cache_key.clone(),
            thinking: self.thinking.clone(),
            reasoning_effort: self.reasoning_effort.clone(),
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

fn retry_after(response: &reqwest::Response) -> Option<u64> {
    response
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok())
}

impl LlmProvider for KimiProvider {
    async fn list_models(&self) -> Result<Vec<ModelInfo>, LlmError> {
        let url = format!("{}/models", self.base_url);
        info!(url, "fetching kimi model list");

        let response = self
            .client
            .get(&url)
            .bearer_auth(&self.api_key)
            .headers(self.headers.clone())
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
            warn!(status, body = %text, "kimi list_models failed");
            return Err(LlmError::Api {
                status,
                message: text,
            });
        }

        let wire: WireModelsResponse = response.json().await?;
        let mut models: Vec<ModelInfo> = wire
            .data
            .into_iter()
            .map(|m| ModelInfo {
                name: m.display_name.unwrap_or_else(|| m.id.clone()),
                id: m.id,
                vendor: "Kimi".to_string(),
            })
            .collect();
        models.sort_by(|a, b| a.name.cmp(&b.name));
        info!(count = models.len(), "fetched kimi models");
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
            "kimi stream request"
        );

        let body = self.build_request_body(&request, true);
        let client = self.client.clone();
        let api_key = self.api_key.clone();
        let endpoint = self.endpoint();
        let headers = self.headers.clone();

        type Inner = EventStream;

        enum Phase {
            Init(Client, String, String, HeaderMap, Box<WireRequest>),
            Streaming(Inner),
        }

        let lazy = stream::unfold(
            Phase::Init(client, api_key, endpoint, headers, Box::new(body)),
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
                                warn!(error = %e, "kimi stream failed");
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
                            warn!(status, body = %text, "kimi stream failed");
                            let empty: Inner = Box::pin(stream::empty());
                            return Some((
                                Err(LlmError::Api { status, message: text }),
                                Phase::Streaming(empty),
                            ));
                        }

                        info!("kimi stream connected");

                        let tool_buffer: Vec<StreamEvent> = Vec::new();

                        let sse = response.bytes_stream().eventsource()
                            .scan(tool_buffer, |buffer, result| {
                                let events: Vec<Result<StreamEvent, LlmError>> = match result {
                                    Ok(event) if event.data == SSE_DONE => {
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

    if let Some(content) = delta["content"].as_str()
        && !content.is_empty()
    {
        return vec![Ok(StreamEvent::TextDelta {
            text: content.to_string(),
        })];
    }

    if let Some(tool_calls) = delta["tool_calls"].as_array() {
        for tc in tool_calls {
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

        for event in tool_buffer.drain(..) {
            events.push(Ok(event));
        }

        if reason == "tool_calls" {
            events.push(Ok(StreamEvent::ToolUseEnd));
        }

        return events;
    }

    vec![]
}

// ─── Wire types (OpenAI-compatible) ──────────────────────────────────────────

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
    #[serde(skip_serializing_if = "Option::is_none")]
    prompt_cache_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    thinking: Option<KimiThinking>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_effort: Option<String>,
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
    display_name: Option<String>,
}

// ─── Kimi headers ────────────────────────────────────────────────────────────

fn build_kimi_headers() -> HeaderMap {
    let mut headers = HeaderMap::new();

    headers.insert("User-Agent", HeaderValue::from_static(USER_AGENT));
    headers.insert("X-Msh-Platform", HeaderValue::from_static("kimi_cli"));
    headers.insert("X-Msh-Version", HeaderValue::from_static(KIMI_CLI_VERSION));
    headers.insert(
        "X-Msh-Device-Name",
        HeaderValue::from_str(&ascii_header_value(&hostname())).unwrap_or_else(|_| HeaderValue::from_static("unknown")),
    );
    headers.insert(
        "X-Msh-Device-Model",
        HeaderValue::from_str(&ascii_header_value(&device_model())).unwrap_or_else(|_| HeaderValue::from_static("unknown")),
    );
    headers.insert(
        "X-Msh-Device-Id",
        HeaderValue::from_str(&get_device_id()).unwrap_or_else(|_| HeaderValue::from_static("unknown")),
    );
    headers.insert(
        "X-Msh-Os-Version",
        HeaderValue::from_str(&ascii_header_value(&os_version())).unwrap_or_else(|_| HeaderValue::from_static("unknown")),
    );

    headers
}

fn ascii_header_value(value: &str) -> String {
    let sanitized: String = value
        .chars()
        .filter(|c| matches!(*c as u32, 0x20..=0x7e))
        .collect();
    if sanitized.trim().is_empty() {
        "unknown".to_string()
    } else {
        sanitized
    }
}

fn hostname() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| "unknown".to_string())
}

fn device_model() -> String {
    let os = env::consts::OS;
    let arch = env::consts::ARCH;

    if os == "linux" {
        let release = std::process::Command::new("uname")
            .arg("-r")
            .output()
            .ok()
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .map(|s| s.trim().to_string())
            .unwrap_or_default();

        if !release.is_empty() && !arch.is_empty() {
            format!("Linux {} {}", release, arch)
        } else if !release.is_empty() {
            format!("Linux {}", release)
        } else {
            format!("Linux {}", arch)
        }
    } else {
        format!("{} {}", os, arch)
    }
}

fn os_version() -> String {
    let os = env::consts::OS;
    if os == "linux" {
        std::process::Command::new("uname")
            .arg("-r")
            .output()
            .ok()
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .map(|s| s.trim().to_string())
            .unwrap_or_else(|| format!("{} unknown", os))
    } else {
        os.to_string()
    }
}

fn get_device_id() -> String {
    let path = PathBuf::from(env::var("HOME").unwrap_or_default()).join(".kimi").join("device_id");

    if let Ok(existing) = std::fs::read_to_string(&path) {
        let trimmed = existing.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }

    // Generate a new UUIDv4 without dashes, matching kimi-cli format
    let id = uuid::Uuid::new_v4().to_string().replace('-', "");
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(&path, &id);
    id
}

// ─── Config helpers ──────────────────────────────────────────────────────────

fn resolve_thinking(config: &Value) -> Option<KimiThinking> {
    let thinking = config.get("thinking")?;
    let t = thinking.get("type")?.as_str()?;
    if t == "enabled" || t == "disabled" {
        Some(KimiThinking {
            r#type: t.to_string(),
        })
    } else {
        None
    }
}

fn resolve_reasoning_effort(config: &Value) -> Option<String> {
    let effort = config.get("reasoning_effort")?.as_str()?;
    let effort = effort.to_lowercase();
    // Clamp xhigh/max to high, matching kimi-cli behavior
    match effort.as_str() {
        "xhigh" | "max" => Some("high".to_string()),
        "off" | "auto" | "low" | "medium" | "high" => Some(effort),
        _ => None,
    }
}

fn resolve_kimi_options(config: &Value) -> (Option<KimiThinking>, Option<String>) {
    let raw_effort = resolve_reasoning_effort(config);

    match raw_effort.as_deref() {
        Some("auto") => (None, None),
        Some("off") => (Some(KimiThinking { r#type: "disabled".to_string() }), None),
        Some(effort) => {
            let thinking = resolve_thinking(config)
                .unwrap_or_else(|| KimiThinking { r#type: "enabled".to_string() });
            (Some(thinking), Some(effort.to_string()))
        }
        None => {
            let thinking = resolve_thinking(config);
            (thinking, None)
        }
    }
}

// ─── ProviderModule implementation ───────────────────────────────────────────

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

    fn build_provider(&self, api_key: &str, base_url: Option<String>, config: &Value) -> KimiProvider {
        let (thinking, reasoning_effort) = resolve_kimi_options(config);
        KimiProvider::new(api_key.to_string(), base_url)
            .with_thinking(thinking)
            .with_reasoning_effort(reasoning_effort)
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
        "Kimi K2 models via OpenAI-compatible API with kimi-cli headers"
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

    fn bind(&self, conversation_id: i64, config: serde_json::Value) -> (ProviderTx, ProviderRx) {
        let (req_tx, req_rx) = tokio::sync::mpsc::unbounded_channel();
        let (resp_tx, resp_rx) = tokio::sync::mpsc::unbounded_channel();

        let api_key = config["api_key"].as_str().unwrap_or("").to_string();
        let base_url = config["base_url"].as_str().map(String::from);
        let (thinking, reasoning_effort) = resolve_kimi_options(&config);

        tokio::spawn(provider_module::run_http_bind_loop(
            req_rx,
            resp_tx,
            move |blocks, selector, tools| {
                let model = match selector {
                    super::types::ModelSelector::Specific(m) => m,
                    super::types::ModelSelector::Lightweight => "kimi-for-coding".into(),
                };
                let provider = KimiProvider::new(api_key.clone(), base_url.clone())
                    .with_conversation_id(conversation_id)
                    .with_thinking(thinking.clone())
                    .with_reasoning_effort(reasoning_effort.clone());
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
                .ok_or_else(|| LlmError::MissingKey("kimi-for-coding".into()))?
                .to_string();
            let base_url = ctx.config["base_url"].as_str().map(String::from);

            let provider = self.build_provider(&api_key, base_url, &ctx.config);
            let request = CompletionRequest {
                model: ctx.model,
                messages: super::render::blocks_to_messages(&ctx.blocks),
                tools: ctx.tools.clone(),
                max_tokens: None,
                temperature: None,
                stream: true,
            };

            let events = provider.stream(request).await?;
            Ok(StreamOutput { events })
        })
    }

    fn list_models(
        &self,
        config: Value,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<ModelInfo>, LlmError>> + Send + '_>> {
        Box::pin(async move {
            let api_key = config["api_key"]
                .as_str()
                .ok_or_else(|| LlmError::MissingKey("kimi-for-coding".into()))?
                .to_string();
            let base_url = config["base_url"].as_str().map(String::from);

            let provider = self.build_provider(&api_key, base_url, &config);
            provider.list_models().await
        })
    }
}
