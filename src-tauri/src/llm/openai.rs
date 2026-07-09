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
            client: crate::http::streaming_client(),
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
            reasoning_effort: request.reasoning.and_then(openai_reasoning_effort),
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
                            // Stage 1: reasoning folds into text exactly as before
                            // the neutral-layer arm existed (§7). No wire change.
                            ContentPart::Reasoning { text, .. } => text_parts.push(text.clone()),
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

impl OpenAiProvider {
    /// Fetch and parse the raw `/models` payload, retaining each model's
    /// `reasoning` object. Shared by `list_models` (sparse projection) and
    /// OpenRouter reasoning capability extraction.
    async fn fetch_wire_models(&self) -> Result<Vec<WireModel>, LlmError> {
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
        Ok(wire.data)
    }

    /// List models, deriving each one's reasoning capability via `reasoning`.
    /// OpenAI and OpenRouter share this provider but extract reasoning
    /// differently (slug map vs the model's `reasoning` object), so the caller
    /// supplies the per-model mapper — keeping that difference at the module
    /// boundary rather than flagging the shared provider.
    async fn list_models_with(
        &self,
        reasoning: impl Fn(&WireModel) -> ReasoningCapability,
    ) -> Result<Vec<ModelInfo>, LlmError> {
        let mut models: Vec<ModelInfo> = self
            .fetch_wire_models()
            .await?
            .into_iter()
            .map(|m| {
                let vendor = self.resolve_vendor(&m.id);
                ModelInfo {
                    reasoning: reasoning(&m),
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
}

/// OpenRouter reasoning derived from a model's `reasoning` object:
/// - object omitted → no effort selection exposed → empty capability (no picker).
/// - `supported_efforts` present → offer exactly those levels.
/// - `supported_efforts` null but the object exists → the gateway accepts any
///   effort, so we offer the portable low/medium/high triad.
fn openrouter_reasoning(model: &WireModel) -> ReasoningCapability {
    use ReasoningLevel::*;
    let Some(reasoning) = &model.reasoning else {
        return ReasoningCapability::default();
    };
    match &reasoning.supported_efforts {
        Some(efforts) => {
            let levels = efforts.iter().filter_map(|e| ReasoningLevel::from_key(e)).collect();
            ReasoningCapability::new(levels)
        }
        None => ReasoningCapability::new(vec![Low, Medium, High]),
    }
}

impl LlmProvider for OpenAiProvider {
    async fn list_models(&self) -> Result<Vec<ModelInfo>, LlmError> {
        // Plain OpenAI: reasoning derives from the model slug.
        self.list_models_with(|m| openai_reasoning_for_slug(&m.id)).await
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

                        // Cross-chunk SSE state: tool events buffered until
                        // MessageEnd, and whether a streaming thinking block is
                        // open so the reasoning→content boundary can finalize it.
                        let state = SseState::default();

                        let sse = response.bytes_stream().eventsource()
                            .scan(state, |state, result| {
                                let events: Vec<Result<StreamEvent, LlmError>> = match result {
                                    Ok(event) if event.data == SSE_DONE => {
                                        // Drain any remaining tool events at stream end
                                        state.tool_buffer.drain(..).map(Ok).collect()
                                    }
                                    Ok(event) => {
                                        parse_sse_chunk(&event.data, state)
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

/// Cross-chunk SSE decoding state threaded through the stream `scan`.
#[derive(Default)]
struct SseState {
    /// Tool events are buffered until `finish_reason` so they emit after MessageEnd.
    tool_buffer: Vec<StreamEvent>,
    /// A streaming thinking block is open and not yet finalized. Set when
    /// reasoning is streamed, cleared by the ThinkingEnd emitted at the
    /// reasoning→content boundary.
    reasoning_open: bool,
}

/// Pull reasoning text out of a delta. OpenRouter sends it two ways: the
/// flattened `reasoning` string and the richer `reasoning_details` array of
/// typed objects (each carrying `text` or `summary`). A chunk usually has one
/// or the other; if both appear we take `reasoning_details` (the richer form)
/// and ignore the flattened duplicate. Native OpenAI emits neither, so this is
/// inert there. Returns the concatenated reasoning text, empty if none.
fn reasoning_text(delta: &Value) -> String {
    if let Some(details) = delta["reasoning_details"].as_array() {
        let mut text = String::new();
        for detail in details {
            let piece = detail["text"].as_str().or_else(|| detail["summary"].as_str());
            if let Some(piece) = piece {
                text.push_str(piece);
            }
        }
        return text;
    }
    delta["reasoning"].as_str().unwrap_or_default().to_string()
}

fn parse_sse_chunk(data: &str, state: &mut SseState) -> Vec<Result<StreamEvent, LlmError>> {
    let value: Value = match serde_json::from_str(data) {
        Ok(v) => v,
        Err(_) => return vec![],
    };

    let choice = match value["choices"].get(0) {
        Some(c) => c,
        None => return vec![],
    };
    let delta = &choice["delta"];

    let mut events = vec![];

    // Reasoning precedes content. Emit it first and mark the thinking block open.
    let reasoning = reasoning_text(delta);
    if !reasoning.is_empty() {
        state.reasoning_open = true;
        events.push(Ok(StreamEvent::ThinkingDelta { text: reasoning }));
    }

    // Text content. A reasoning→content boundary finalizes the thinking block.
    if let Some(content) = delta["content"].as_str()
        && !content.is_empty()
    {
        if state.reasoning_open {
            state.reasoning_open = false;
            events.push(Ok(StreamEvent::ThinkingEnd));
        }
        events.push(Ok(StreamEvent::TextDelta {
            text: content.to_string(),
        }));
    }

    if !events.is_empty() {
        return events;
    }

    // Tool calls are buffered until MessageEnd. Their arrival also ends reasoning.
    if let Some(tool_calls) = delta["tool_calls"].as_array() {
        if state.reasoning_open {
            state.reasoning_open = false;
            events.push(Ok(StreamEvent::ThinkingEnd));
        }
        for tc in tool_calls {
            debug!(tool_call = ?tc, "openai tool_call chunk");
            if let Some(name) = tc["function"]["name"].as_str() {
                let id = tc["id"].as_str().unwrap_or("").to_string();
                state.tool_buffer.push(StreamEvent::ToolUseStart {
                    id,
                    name: name.to_string(),
                });
            }
            if let Some(args) = tc["function"]["arguments"].as_str()
                && !args.is_empty()
            {
                state.tool_buffer.push(StreamEvent::ToolUseInputDelta {
                    json: args.to_string(),
                });
            }
        }
        return events;
    }

    // Finish reason: close reasoning, then MessageEnd, then buffered tool events.
    if let Some(reason) = choice["finish_reason"].as_str() {
        let stop_reason = match reason {
            "tool_calls" => StopReason::ToolUse,
            "length" => StopReason::MaxTokens,
            _ => StopReason::EndTurn,
        };

        if state.reasoning_open {
            state.reasoning_open = false;
            events.push(Ok(StreamEvent::ThinkingEnd));
        }

        events.push(Ok(StreamEvent::MessageEnd {
            usage: Usage::default(),
            stop_reason,
        }));

        // Emit buffered tool events after MessageEnd
        for event in state.tool_buffer.drain(..) {
            events.push(Ok(event));
        }

        // Emit ToolUseEnd if this was a tool_use stop
        if reason == "tool_calls" {
            events.push(Ok(StreamEvent::ToolUseEnd));
        }

        return events;
    }

    events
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
    name: Option<String>,
    /// OpenRouter's per-model reasoning descriptor. Absent on plain OpenAI,
    /// whose models endpoint carries no capability data — that path uses a
    /// base-slug map instead.
    #[serde(default)]
    reasoning: Option<WireModelReasoning>,
}

/// The `reasoning` object on an OpenRouter `/models` entry. Its presence means
/// the model supports reasoning; `supported_efforts`, when populated, lists the
/// exact effort levels the model exposes for selection.
#[derive(Deserialize)]
struct WireModelReasoning {
    #[serde(default)]
    supported_efforts: Option<Vec<String>>,
}

// --- Reasoning level helpers ---

/// Translate a selected level into OpenAI/OpenRouter's `reasoning_effort`
/// value. Off/Auto/Max have no `reasoning_effort` representation (and are
/// never advertised for these providers), so they map to None — deferring to
/// the model default rather than sending an invalid value.
fn openai_reasoning_effort(level: ReasoningLevel) -> Option<String> {
    use ReasoningLevel::*;
    match level {
        Minimal => Some("minimal"),
        Low => Some("low"),
        Medium => Some("medium"),
        High => Some("high"),
        XHigh => Some("xhigh"),
        Off | Auto | Max => None,
    }
    .map(str::to_string)
}

/// OpenAI's `/v1/models` carries no capability data, so reasoning levels come
/// from a base-slug map of the documented `reasoning_effort` enum
/// (`minimal/low/medium/high/xhigh`). The slug is normalized first: a trailing
/// dated snapshot suffix (`-2026-04-23`) is stripped so dated pins share their
/// base entry, while identity suffixes (`-pro`/`-mini`/`-nano`/`-codex`) stay.
fn openai_reasoning_for_slug(external_id: &str) -> ReasoningCapability {
    use ReasoningLevel::*;
    let slug = normalize_openai_slug(external_id);

    // gpt-5.4 / gpt-5.5 (incl. -pro) add xhigh on top of the standard tiers.
    if slug.starts_with("gpt-5.4") || slug.starts_with("gpt-5.5") {
        return ReasoningCapability::new(vec![Minimal, Low, Medium, High, XHigh]);
    }
    // Other gpt-5 family members expose the standard reasoning_effort tiers.
    if slug.starts_with("gpt-5") {
        return ReasoningCapability::new(vec![Minimal, Low, Medium, High]);
    }
    // o-series reasoning models: low/medium/high (no minimal).
    if slug.starts_with("o1") || slug.starts_with("o3") || slug.starts_with("o4") {
        return ReasoningCapability::new(vec![Low, Medium, High]);
    }
    ReasoningCapability::default()
}

/// Strip a trailing dated snapshot suffix like `-2026-04-23` so dated model
/// pins resolve to their base family entry.
fn normalize_openai_slug(external_id: &str) -> &str {
    let bytes = external_id.as_bytes();
    // Match a `-YYYY-MM-DD` tail and trim it.
    if bytes.len() > 11 {
        let tail = &external_id[external_id.len() - 11..];
        let t = tail.as_bytes();
        if t[0] == b'-'
            && t[1..5].iter().all(u8::is_ascii_digit)
            && t[5] == b'-'
            && t[6..8].iter().all(u8::is_ascii_digit)
            && t[8] == b'-'
            && t[9..11].iter().all(u8::is_ascii_digit)
        {
            return &external_id[..external_id.len() - 11];
        }
    }
    external_id
}

/// Build an `OpenAiProvider` from instance config via `ctor` (either
/// `OpenAiProvider::new` for OpenAI or `::openrouter` for OpenRouter).
/// Single source of truth for reading `api_key`/`base_url` across the
/// fallible operations of both modules. `provider_type` names the provider
/// in the missing-key error.
fn provider_from_config(
    config: &Value,
    provider_type: &str,
    ctor: fn(String, Option<String>) -> OpenAiProvider,
) -> Result<OpenAiProvider, LlmError> {
    let api_key = config["api_key"]
        .as_str()
        .ok_or_else(|| LlmError::MissingKey(provider_type.into()))?
        .to_string();
    let base_url = config["base_url"].as_str().map(String::from);
    Ok(ctor(api_key, base_url))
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
            move |blocks, selector, tools, reasoning| {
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
                    reasoning,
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
            let provider = provider_from_config(&ctx.config, "openai", OpenAiProvider::new)?;
            let request = CompletionRequest {
                model: ctx.model,
                messages: super::render::blocks_to_messages(&ctx.blocks),
                tools: ctx.tools.clone(),
                max_tokens: None,
                temperature: None,
                stream: true,
                // Legacy stream(ctx) path: no per-conversation reasoning.
                reasoning: None,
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
            provider_from_config(&config, "openai", OpenAiProvider::new)?
                .list_models()
                .await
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
            move |blocks, selector, tools, reasoning| {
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
                    reasoning,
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
            let provider = provider_from_config(&ctx.config, "openrouter", OpenAiProvider::openrouter)?;
            let request = CompletionRequest {
                model: ctx.model,
                messages: super::render::blocks_to_messages(&ctx.blocks),
                tools: ctx.tools.clone(),
                max_tokens: None,
                temperature: None,
                stream: true,
                // Legacy stream(ctx) path: no per-conversation reasoning.
                reasoning: None,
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
            // OpenRouter: reasoning derives from each model's `reasoning` object.
            provider_from_config(&config, "openrouter", OpenAiProvider::openrouter)?
                .list_models_with(openrouter_reasoning)
                .await
        })
    }
}

#[cfg(test)]
mod sse_reasoning_tests {
    use super::*;
    use serde_json::json;

    fn parse(chunk: Value, state: &mut SseState) -> Vec<StreamEvent> {
        parse_sse_chunk(&chunk.to_string(), state)
            .into_iter()
            .map(|r| r.expect("chunk parses cleanly"))
            .collect()
    }

    /// The flattened `delta.reasoning` string becomes a ThinkingDelta.
    #[test]
    fn reasoning_string_becomes_thinking_delta() {
        let mut state = SseState::default();
        let events = parse(
            json!({ "choices": [{ "delta": { "reasoning": "pondering" } }] }),
            &mut state,
        );
        assert!(matches!(events.as_slice(), [StreamEvent::ThinkingDelta { text }] if text == "pondering"));
        assert!(state.reasoning_open);
    }

    /// The richer `delta.reasoning_details` array is concatenated (text, then
    /// summary fallback) into a single ThinkingDelta; empty entries are skipped.
    #[test]
    fn reasoning_details_array_becomes_thinking_delta() {
        let mut state = SseState::default();
        let events = parse(
            json!({ "choices": [{ "delta": { "reasoning_details": [
                { "type": "reasoning.text", "text": "step one " },
                { "type": "reasoning.summary", "summary": "step two" },
                { "type": "reasoning.text", "text": "" },
            ] } }] }),
            &mut state,
        );
        assert!(matches!(events.as_slice(), [StreamEvent::ThinkingDelta { text }] if text == "step one step two"));
    }

    /// When a chunk streams reasoning then later carries content, exactly one
    /// ThinkingEnd is emitted at the boundary, before the TextDelta.
    #[test]
    fn reasoning_to_content_transition_emits_one_thinking_end() {
        let mut state = SseState::default();
        let first = parse(
            json!({ "choices": [{ "delta": { "reasoning": "thinking" } }] }),
            &mut state,
        );
        assert!(matches!(first.as_slice(), [StreamEvent::ThinkingDelta { .. }]));

        let second = parse(
            json!({ "choices": [{ "delta": { "content": "answer" } }] }),
            &mut state,
        );
        assert!(matches!(
            second.as_slice(),
            [StreamEvent::ThinkingEnd, StreamEvent::TextDelta { text }] if text == "answer"
        ));
        assert!(!state.reasoning_open);

        // A subsequent content chunk must not emit another ThinkingEnd.
        let third = parse(
            json!({ "choices": [{ "delta": { "content": " more" } }] }),
            &mut state,
        );
        assert!(matches!(third.as_slice(), [StreamEvent::TextDelta { text }] if text == " more"));
    }

    /// Plain content with no preceding reasoning is unchanged: a bare TextDelta.
    #[test]
    fn content_without_reasoning_is_plain_text_delta() {
        let mut state = SseState::default();
        let events = parse(
            json!({ "choices": [{ "delta": { "content": "hello" } }] }),
            &mut state,
        );
        assert!(matches!(events.as_slice(), [StreamEvent::TextDelta { text }] if text == "hello"));
    }

    /// A finish_reason after streamed reasoning finalizes the thinking block
    /// before MessageEnd.
    #[test]
    fn finish_after_reasoning_emits_thinking_end_then_message_end() {
        let mut state = SseState::default();
        parse(
            json!({ "choices": [{ "delta": { "reasoning": "thinking" } }] }),
            &mut state,
        );
        let events = parse(
            json!({ "choices": [{ "delta": {}, "finish_reason": "stop" }] }),
            &mut state,
        );
        assert!(matches!(
            events.as_slice(),
            [StreamEvent::ThinkingEnd, StreamEvent::MessageEnd { .. }]
        ));
    }
}

#[cfg(test)]
mod openrouter_reasoning_tests {
    use super::*;
    use ReasoningLevel::*;

    fn model(reasoning: Value) -> WireModel {
        let mut obj = serde_json::Map::new();
        obj.insert("id".into(), Value::String("moonshotai/kimi".into()));
        if !reasoning.is_null() {
            obj.insert("reasoning".into(), reasoning);
        }
        serde_json::from_value(Value::Object(obj)).expect("wire model deserializes")
    }

    /// `supported_efforts` present → offer exactly those levels, mapped via the
    /// canonical key vocabulary.
    #[test]
    fn supported_efforts_present_maps_each_level() {
        let cap = openrouter_reasoning(&model(serde_json::json!({
            "supported_efforts": ["low", "medium", "high", "xhigh"]
        })));
        assert_eq!(cap.levels, vec![Low, Medium, High, XHigh]);
    }

    /// reasoning object exists but `supported_efforts` is null → fall back to
    /// the portable low/medium/high gateway triad.
    #[test]
    fn supported_efforts_null_falls_back_to_triad() {
        let cap = openrouter_reasoning(&model(serde_json::json!({ "mandatory": true })));
        assert_eq!(cap.levels, vec![Low, Medium, High]);
    }

    /// reasoning object omitted entirely → no effort selection → empty
    /// capability (no picker). This is the Kimi-K2.7-code shape.
    #[test]
    fn reasoning_omitted_yields_empty_capability() {
        let cap = openrouter_reasoning(&model(Value::Null));
        assert!(cap.is_empty());
    }
}

/// Stage-1 neutral-layer golden (§7 / §10.1): a thinking-bearing block set must
/// serialize to byte-identical chat-completions wire before and after the
/// `ContentPart::Reasoning` refactor. The literal below is the pre-refactor
/// expectation (thinking folded into assistant `content`); the reasoning arm
/// must reproduce it exactly.
#[cfg(test)]
mod stage1_reasoning_wire_golden {
    use super::*;
    use crate::chat::{Block, Role as ChatRole};

    fn block(id: i64, role: Option<ChatRole>, ty: &str, fields: &[(&str, &str)]) -> Block {
        let mut m = serde_json::Map::new();
        for (k, v) in fields {
            m.insert((*k).into(), Value::String((*v).into()));
        }
        Block { id, role, block_type: ty.into(), created_at: String::new(), fields: m }
    }

    /// blocks → `render::blocks_to_messages` → `convert_messages` → wire JSON,
    /// asserted against the fixed pre-refactor expectation.
    #[test]
    fn thinking_bearing_blocks_produce_unchanged_wire() {
        let blocks = vec![
            block(1, Some(ChatRole::Assistant), "thinking", &[("content", "let me think")]),
            block(2, Some(ChatRole::Assistant), "text", &[("content", "the answer")]),
            block(3, Some(ChatRole::Assistant), "tool_call", &[
                ("tool_call_id", "call_1"),
                ("name", "search"),
                ("input", "{\"q\":\"x\"}"),
            ]),
            block(4, Some(ChatRole::Assistant), "tool_result", &[
                ("tool_call_id", "call_1"),
                ("content", "result data"),
            ]),
        ];

        let provider = OpenAiProvider::new("test-key".into(), None);
        let wire = provider.convert_messages(&super::super::render::blocks_to_messages(&blocks));

        let actual = serde_json::to_value(&wire).expect("wire serializes");
        let expected = serde_json::json!([
            {
                "role": "assistant",
                "content": "let me think\nthe answer",
                "tool_calls": [{
                    "id": "call_1",
                    "type": "function",
                    "function": { "name": "search", "arguments": "{\"q\":\"x\"}" }
                }]
            },
            {
                "role": "tool",
                "content": "result data",
                "tool_call_id": "call_1"
            }
        ]);
        assert_eq!(actual, expected);
    }
}
