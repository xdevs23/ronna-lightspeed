use std::future::Future;
use std::pin::Pin;

use eventsource_stream::Eventsource;
use futures::stream::{self, StreamExt};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tracing::{debug, info, warn};

use crate::store::StoreError;

use super::LlmProvider;
use super::provider_module::{self, ProviderModule, StreamContext, StreamOutput};
use super::types::*;

use crate::chat::{Block, Role as ChatRole};

const API_VERSION: &str = "2023-06-01";
const DEFAULT_BASE_URL: &str = "https://api.anthropic.com";

/// Derive the effective role for message grouping. Roleless tool_result/tool_error
/// blocks map to Tool (rendered as user messages per API contract).
/// Streaming blocks are ephemeral — they are replaced by final blocks and must
/// never be sent to the LLM API. Skipping them here prevents empty assistant
/// messages when a streaming_tool_call exists but its tool_call counterpart
/// has not yet been inserted.
fn effective_role(block: &Block) -> Option<ChatRole> {
    match block.block_type.as_str() {
        "streaming" | "streaming_tool_call" | "streaming_thinking" => None,
        "tool_result" | "tool_error" => Some(ChatRole::Tool),
        _ => block.role,
    }
}

/// Convert Ronna blocks into Anthropic messages with native tool support.
fn blocks_to_messages(blocks: &[Block]) -> Vec<Message> {
    let mut messages = Vec::new();
    let mut i = 0;
    while i < blocks.len() {
        let role = match effective_role(&blocks[i]) {
            Some(r) => r,
            None => { i += 1; continue; }
        };
        let start = i;
        while i < blocks.len() && effective_role(&blocks[i]) == Some(role) {
            i += 1;
        }
        let group = &blocks[start..i];
        let llm_role = match role {
            ChatRole::System => Role::System,
            ChatRole::Assistant => Role::Assistant,
            ChatRole::User | ChatRole::Tool => Role::User,
        };
        messages.push(Message {
            role: llm_role,
            content: render_group(group),
        });
    }
    messages
}

/// Render a group of same-role blocks. Uses native ContentParts when tool
/// blocks are present, falls back to plain text otherwise.
fn str_field<'a>(block: &'a Block, key: &str) -> &'a str {
    block.fields.get(key).and_then(|v| v.as_str()).unwrap_or("")
}

fn render_group(blocks: &[Block]) -> MessageContent {
    let has_tool_blocks = blocks.iter().any(|b| {
        matches!(b.block_type.as_str(), "tool_call" | "tool_result" | "tool_error")
    });

    if !has_tool_blocks {
        return super::render::render_blocks_to_text(blocks);
    }

    let parts: Vec<ContentPart> = blocks
        .iter()
        .filter_map(|block| match block.block_type.as_str() {
            "text" => Some(ContentPart::Text { text: str_field(block, "content").to_string() }),
            "tool_call" => {
                let input = str_field(block, "input");
                let input_value = serde_json::from_str(input)
                    .unwrap_or(Value::String(input.to_string()));
                Some(ContentPart::ToolUse {
                    id: str_field(block, "tool_call_id").to_string(),
                    name: str_field(block, "name").to_string(),
                    input: input_value,
                })
            }
            "tool_result" => {
                Some(ContentPart::ToolResult {
                    tool_use_id: str_field(block, "tool_call_id").to_string(),
                    content: str_field(block, "content").to_string(),
                })
            }
            "tool_error" => {
                Some(ContentPart::ToolResult {
                    tool_use_id: str_field(block, "tool_call_id").to_string(),
                    content: str_field(block, "error").to_string(),
                })
            }
            // Reasoning is a first-class neutral part (§7), never stringified.
            // The stored continuity payload (§8.4 read-back) rides along.
            "thinking" | "streaming_thinking" => Some(ContentPart::Reasoning {
                text: str_field(block, "content").to_string(),
                opaque: super::render::block_opaque_payload(block),
            }),
            "status" | "streaming" | "streaming_tool_call" => None,
            "quote" => Some(ContentPart::Text {
                text: super::render::render_quote(str_field(block, "text")),
            }),
            "code" => Some(ContentPart::Text {
                text: super::render::render_code(
                    block.fields.get("language").and_then(|v| v.as_str()),
                    str_field(block, "content"),
                ),
            }),
            unknown => {
                tracing::warn!(block_type = unknown, block_id = block.id, "unknown block type in render_group");
                None
            }
        })
        .collect();

    MessageContent::Parts(parts)
}

pub struct AnthropicProvider {
    client: Client,
    api_key: String,
    base_url: String,
}

fn retry_after(response: &reqwest::Response) -> Option<u64> {
    response
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok())
}

impl AnthropicProvider {
    pub fn new(api_key: String, base_url: Option<String>) -> Self {
        Self {
            client: crate::http::streaming_client(),
            api_key,
            base_url: base_url.unwrap_or_else(|| DEFAULT_BASE_URL.to_string()),
        }
    }

    /// Build the wire request. `include_reasoning_payloads` is the §8.5 knob;
    /// the returned bool reports whether any stored payload was replayed.
    fn build_request_body(
        &self,
        request: &CompletionRequest,
        stream: bool,
        include_reasoning_payloads: bool,
    ) -> (WireRequest, bool) {
        let (system, messages, carried_payloads) =
            self.convert_messages(&request.messages, include_reasoning_payloads);

        let tools: Vec<WireTool> = request
            .tools
            .iter()
            .map(|t| WireTool {
                name: t.name.clone(),
                description: t.description.clone(),
                input_schema: t.parameters.clone(),
            })
            .collect();

        // Reasoning maps to adaptive thinking plus an optional effort tier.
        // Opus 4.7+ reject manual budget_tokens, so adaptive is the path; Auto
        // means "model decides" — adaptive thinking with no effort.
        let (thinking, effort) = match request.reasoning {
            Some(level) => (
                Some(WireThinkingRequest { r#type: "adaptive" }),
                anthropic_effort(level),
            ),
            None => (None, None),
        };

        let body = WireRequest {
            model: request.model.clone(),
            max_tokens: request.max_tokens.unwrap_or(32768),
            system,
            messages,
            tools: if tools.is_empty() { None } else { Some(tools) },
            temperature: request.temperature,
            stream,
            thinking,
            effort,
        };
        (body, carried_payloads)
    }

    fn convert_messages(
        &self,
        messages: &[Message],
        include_reasoning_payloads: bool,
    ) -> (Option<String>, Vec<WireMessage>, bool) {
        let mut system = None;
        let mut wire_messages = Vec::new();
        let mut carried_payloads = false;

        for msg in messages {
            if msg.role == Role::System {
                if let MessageContent::Text(text) = &msg.content {
                    system = Some(text.clone());
                }
                continue;
            }

            let role = match msg.role {
                Role::User => "user",
                Role::Assistant => "assistant",
                Role::System => unreachable!(),
            };

            let content = match &msg.content {
                MessageContent::Text(text) => {
                    WireContent::Array(vec![WireContentBlock::Text { text: text.clone() }])
                }
                MessageContent::Parts(parts) => WireContent::Array(
                    parts
                        .iter()
                        .map(|p| {
                            wire_content_block(p, include_reasoning_payloads, &mut carried_payloads)
                        })
                        .collect(),
                ),
            };

            wire_messages.push(WireMessage {
                role: role.to_string(),
                content,
            });
        }

        (system, wire_messages, carried_payloads)
    }

}

/// Route one neutral part into its Anthropic wire block. §8.3 gate: reasoning
/// replays natively — `{type:"thinking", thinking, signature}` — only for the
/// Anthropic payload variant while the §8.5 knob admits payloads; a foreign
/// variant or absent payload is OMITTED (the text renders as the plain text
/// block it always was — never adapted).
fn wire_content_block(
    part: &ContentPart,
    include_reasoning_payloads: bool,
    carried_payloads: &mut bool,
) -> WireContentBlock {
    match part {
        ContentPart::Text { text } => WireContentBlock::Text { text: text.clone() },
        ContentPart::Reasoning { text, opaque } => match opaque {
            Some(OpaquePayload::Anthropic { signature }) if include_reasoning_payloads => {
                *carried_payloads = true;
                WireContentBlock::Thinking {
                    thinking: text.clone(),
                    signature: signature.clone(),
                }
            }
            _ => WireContentBlock::Text { text: text.clone() },
        },
        ContentPart::ToolUse { id, name, input } => WireContentBlock::ToolUse {
            id: id.clone(),
            name: name.clone(),
            input: input.clone(),
        },
        ContentPart::ToolResult {
            tool_use_id,
            content,
        } => WireContentBlock::ToolResult {
            tool_use_id: tool_use_id.clone(),
            content: content.clone(),
        },
    }
}

impl AnthropicProvider {
    /// Fetch and parse the raw `/v1/models` payload, retaining capability
    /// fields. Shared by `list_models` (sparse projection) and reasoning
    /// capability extraction (reads `capabilities.effort`/`thinking`).
    async fn fetch_wire_models(&self) -> Result<Vec<WireModel>, LlmError> {
        let url = format!("{}/v1/models", self.base_url);
        info!(url, "fetching model list");

        let response = self
            .client
            .get(&url)
            .header("x-api-key", &self.api_key)
            .header("anthropic-version", API_VERSION)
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

}

/// Map one model's self-described `capabilities` into canonical reasoning
/// levels. Effort levels (low/medium/high/xhigh/max) come straight from
/// `capabilities.effort`; `thinking.types.adaptive` surfaces as "auto".
/// The `effort` tier sent alongside adaptive thinking. `Auto` defers to the
/// model (no effort); `Off` shouldn't reach Anthropic (never advertised) but
/// maps to no effort defensively.
fn anthropic_effort(level: ReasoningLevel) -> Option<String> {
    use ReasoningLevel::*;
    match level {
        Low => Some("low"),
        Medium => Some("medium"),
        High => Some("high"),
        XHigh => Some("xhigh"),
        Max => Some("max"),
        Auto | Off | Minimal => None,
    }
    .map(str::to_string)
}

fn reasoning_from_capabilities(caps: &Option<WireCapabilities>) -> ReasoningCapability {
    let Some(caps) = caps else {
        return ReasoningCapability::default();
    };

    let mut levels = Vec::new();
    if caps.thinking.as_ref().is_some_and(|t| t.supported && t.types.adaptive.supported) {
        levels.push(ReasoningLevel::Auto);
    }
    if let Some(effort) = caps.effort.as_ref().filter(|e| e.supported) {
        for (supported, level) in [
            (effort.low.supported, ReasoningLevel::Low),
            (effort.medium.supported, ReasoningLevel::Medium),
            (effort.high.supported, ReasoningLevel::High),
            (effort.xhigh.supported, ReasoningLevel::XHigh),
            (effort.max.supported, ReasoningLevel::Max),
        ] {
            if supported {
                levels.push(level);
            }
        }
    }

    ReasoningCapability::new(levels)
}

impl LlmProvider for AnthropicProvider {
    async fn list_models(&self) -> Result<Vec<ModelInfo>, LlmError> {
        let vendor = if self.base_url == DEFAULT_BASE_URL {
            "Anthropic"
        } else {
            "Anthropic (custom)"
        };

        let mut models: Vec<ModelInfo> = self
            .fetch_wire_models()
            .await?
            .into_iter()
            .map(|m| ModelInfo {
                reasoning: reasoning_from_capabilities(&m.capabilities),
                name: m.display_name.unwrap_or_else(|| m.id.clone()),
                id: m.id,
                vendor: vendor.to_string(),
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
        Ok(self.open_turn(request, true).await?.events)
    }
}

impl AnthropicProvider {
    /// Open one streaming turn. `include_reasoning_payloads` is the §8.5
    /// knob; the returned [`provider_module::OpenedTurn`] reports whether the
    /// built request actually carried replayed payloads.
    pub(super) async fn open_turn(
        &self,
        request: CompletionRequest,
        include_reasoning_payloads: bool,
    ) -> Result<provider_module::OpenedTurn, LlmError> {
        let msg_count = request.messages.len();
        info!(
            model = %request.model,
            messages = msg_count,
            "anthropic stream request"
        );
        debug!(body = ?serde_json::to_string(&request.messages), "request messages");

        let (body, carried_payloads) =
            self.build_request_body(&request, true, include_reasoning_payloads);
        let client = self.client.clone();
        let api_key = self.api_key.clone();
        let url = format!("{}/v1/messages", self.base_url);

        type Inner = EventStream;

        enum Phase {
            Init(Client, String, String, WireRequest),
            Streaming(Inner),
        }

        let lazy = stream::unfold(
            Phase::Init(client, api_key, url, body),
            |phase| async move {
                match phase {
                    Phase::Init(client, api_key, url, body) => {
                        let result = client
                            .post(&url)
                            .header("x-api-key", &api_key)
                            .header("anthropic-version", API_VERSION)
                            .json(&body)
                            .send()
                            .await;

                        let response = match result {
                            Ok(r) => r,
                            Err(e) => {
                                warn!(error = %e, "anthropic stream failed");
                                let empty = Box::pin(stream::empty()) as Inner;
                                return Some((Err(LlmError::Http(e)), Phase::Streaming(empty)));
                            }
                        };

                        if !response.status().is_success() {
                            let status = response.status().as_u16();
                            if status == 429 {
                                let empty = Box::pin(stream::empty()) as Inner;
                                return Some((
                                    Err(LlmError::RateLimited {
                                        retry_after_secs: retry_after(&response),
                                    }),
                                    Phase::Streaming(empty),
                                ));
                            }
                            let text = response.text().await.unwrap_or_default();
                            warn!(status, body = %text, "anthropic stream failed");
                            let empty = Box::pin(stream::empty()) as Inner;
                            return Some((
                                Err(LlmError::Api { status, message: text }),
                                Phase::Streaming(empty),
                            ));
                        }

                        info!("anthropic stream connected");

                        let state = AnthropicSseState::default();

                        let sse = response.bytes_stream().eventsource()
                            .scan(state, |state, result| {
                                let events: Vec<Result<StreamEvent, LlmError>> = match result {
                                    Ok(event) => {
                                        parse_sse_event(&event.data, state)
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

        Ok(provider_module::OpenedTurn {
            events: Box::pin(lazy),
            carried_payloads,
        })
    }
}

/// Cross-event SSE state: tool events buffered until MessageEnd (existing
/// behavior), plus the open `thinking` content block's accumulated signature
/// (§8.1 — the signature IS the Anthropic continuity payload, streamed in
/// `signature_delta` fragments and captured onto the closing ThinkingEnd).
#[derive(Default)]
struct AnthropicSseState {
    tool_buffer: Vec<StreamEvent>,
    /// `Some` while a `thinking` content block is open; the accumulated
    /// signature (possibly empty — not every stream signs).
    thinking: Option<String>,
}

fn parse_sse_event(data: &str, state: &mut AnthropicSseState) -> Vec<Result<StreamEvent, LlmError>> {
    let value: Value = match serde_json::from_str(data) {
        Ok(v) => v,
        Err(e) => return vec![Err(LlmError::Json(e))],
    };

    let event_type = match value["type"].as_str() {
        Some(t) => t,
        None => return vec![],
    };

    match event_type {
        "content_block_delta" => {
            let delta_type = match value["delta"]["type"].as_str() {
                Some(t) => t,
                None => return vec![],
            };
            match delta_type {
                "text_delta" => {
                    let text = value["delta"]["text"].as_str().unwrap_or("").to_string();
                    vec![Ok(StreamEvent::TextDelta { text })]
                }
                // Thinking streams live; the block itself is created lazily by
                // ingestion on the first ThinkingDelta (no ThinkingStart —
                // the chat-base pattern, §5.2). Opening the state defensively
                // here also covers a delta without its content_block_start.
                "thinking_delta" => {
                    state.thinking.get_or_insert_with(String::new);
                    let text = value["delta"]["thinking"].as_str().unwrap_or("").to_string();
                    vec![Ok(StreamEvent::ThinkingDelta { text })]
                }
                // The signature arrives in fragments alongside/after the
                // thinking text; accumulate until content_block_stop.
                "signature_delta" => {
                    let fragment = value["delta"]["signature"].as_str().unwrap_or("");
                    state.thinking.get_or_insert_with(String::new).push_str(fragment);
                    vec![]
                }
                "input_json_delta" => {
                    let json = value["delta"]["partial_json"].as_str().unwrap_or("").to_string();
                    state.tool_buffer.push(StreamEvent::ToolUseInputDelta { json });
                    vec![]
                }
                _ => vec![],
            }
        }
        "content_block_start" => {
            match value["content_block"]["type"].as_str().unwrap_or("") {
                "tool_use" => {
                    let id = value["content_block"]["id"].as_str().unwrap_or("").to_string();
                    let name = value["content_block"]["name"].as_str().unwrap_or("").to_string();
                    state.tool_buffer.push(StreamEvent::ToolUseStart { id, name });
                }
                "thinking" => {
                    state.thinking = Some(String::new());
                }
                _ => {}
            }
            vec![]
        }
        "content_block_stop" => {
            // Anthropic streams content blocks sequentially, so an open
            // thinking state means this stop closes THE thinking block: emit
            // ThinkingEnd live (ingestion finalizes on it — buffering past
            // MessageEnd would orphan the block) carrying the accumulated
            // signature as the continuity payload (§8.4 item 3).
            if let Some(signature) = state.thinking.take() {
                let opaque =
                    (!signature.is_empty()).then(|| OpaquePayload::Anthropic { signature });
                return vec![Ok(StreamEvent::ThinkingEnd { opaque })];
            }
            state.tool_buffer.push(StreamEvent::ToolUseEnd);
            vec![]
        }
        "message_delta" => {
            let stop_reason = match value["delta"]["stop_reason"].as_str() {
                Some("tool_use") => StopReason::ToolUse,
                Some("max_tokens") => StopReason::MaxTokens,
                _ => StopReason::EndTurn,
            };
            let usage = Usage {
                input_tokens: 0,
                output_tokens: value["usage"]["output_tokens"].as_u64().unwrap_or(0) as u32,
                reasoning_tokens: None,
            };

            // Emit MessageEnd first, then buffered tool events
            let mut events = vec![Ok(StreamEvent::MessageEnd { usage, stop_reason })];
            for event in state.tool_buffer.drain(..) {
                events.push(Ok(event));
            }
            events
        }
        _ => vec![],
    }
}

// --- Wire types for Anthropic API serialization ---

#[derive(Serialize)]
struct WireRequest {
    model: String,
    max_tokens: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    system: Option<String>,
    messages: Vec<WireMessage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<Vec<WireTool>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f32>,
    stream: bool,
    /// Adaptive thinking, set when the conversation selects a reasoning level.
    #[serde(skip_serializing_if = "Option::is_none")]
    thinking: Option<WireThinkingRequest>,
    /// Effort tier for adaptive thinking (low/medium/high/xhigh/max).
    #[serde(skip_serializing_if = "Option::is_none")]
    effort: Option<String>,
}

#[derive(Serialize)]
struct WireThinkingRequest {
    r#type: &'static str,
}

#[derive(Serialize)]
struct WireMessage {
    role: String,
    content: WireContent,
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum WireContent {
    Text(String),
    Array(Vec<WireContentBlock>),
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum WireContentBlock {
    Text {
        text: String,
    },
    /// The native reasoning echo (§8.1): the block's thinking text plus the
    /// server's `signature` — the Anthropic continuity payload, replayed
    /// verbatim so tool-call turns keep their chain.
    Thinking {
        thinking: String,
        signature: String,
    },
    #[serde(rename = "tool_use")]
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    #[serde(rename = "tool_result")]
    ToolResult {
        tool_use_id: String,
        content: String,
    },
}

#[derive(Serialize)]
struct WireTool {
    name: String,
    description: String,
    input_schema: Value,
}

#[derive(Deserialize)]
struct WireModelsResponse {
    data: Vec<WireModel>,
}

#[derive(Deserialize)]
struct WireModel {
    id: String,
    display_name: Option<String>,
    #[serde(default)]
    capabilities: Option<WireCapabilities>,
}

/// Subset of `/v1/models` `capabilities` we read for reasoning. Anthropic
/// self-describes the supported effort levels and thinking types per model.
#[derive(Deserialize)]
struct WireCapabilities {
    #[serde(default)]
    effort: Option<WireEffort>,
    #[serde(default)]
    thinking: Option<WireThinking>,
}

#[derive(Deserialize)]
struct WireEffort {
    #[serde(default)]
    supported: bool,
    #[serde(default)]
    low: WireSupport,
    #[serde(default)]
    medium: WireSupport,
    #[serde(default)]
    high: WireSupport,
    #[serde(default)]
    xhigh: WireSupport,
    #[serde(default)]
    max: WireSupport,
}

#[derive(Deserialize)]
struct WireThinking {
    #[serde(default)]
    supported: bool,
    #[serde(default)]
    types: WireThinkingTypes,
}

#[derive(Deserialize, Default)]
struct WireThinkingTypes {
    #[serde(default)]
    adaptive: WireSupport,
}

#[derive(Deserialize, Default)]
struct WireSupport {
    #[serde(default)]
    supported: bool,
}

// --- ProviderModule implementation ---

pub struct AnthropicModule {
    store: super::http_store::HttpProviderStore,
}

impl AnthropicModule {
    pub async fn new(tx: crate::store::StoreTx) -> Self {
        let store = super::http_store::HttpProviderStore::new(tx, "anthropic", "provider_anthropic")
            .await
            .expect("anthropic domain migration failed");
        Self { store }
    }

    /// Build an HTTP provider from instance config. Single source of truth
    /// for reading `api_key`/`base_url`, shared by the fallible operations.
    fn provider_from_config(config: &Value) -> Result<AnthropicProvider, LlmError> {
        let api_key = config["api_key"]
            .as_str()
            .ok_or_else(|| LlmError::MissingKey("anthropic".into()))?
            .to_string();
        let base_url = config["base_url"].as_str().map(String::from);
        Ok(AnthropicProvider::new(api_key, base_url))
    }
}

impl ProviderModule for AnthropicModule {
    fn type_id(&self) -> &'static str {
        "anthropic"
    }

    fn display_name(&self) -> &'static str {
        "Anthropic"
    }

    fn description(&self) -> &'static str {
        "Claude models via Messages API"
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

        tokio::spawn(provider_module::run_http_bind_loop_with_replay(
            req_rx,
            resp_tx,
            move |blocks, selector, tools, reasoning, include_reasoning_payloads| {
                let model = match selector {
                    super::types::ModelSelector::Specific(m) => m,
                    // TODO: get the correct model dynamically
                    super::types::ModelSelector::Lightweight => "claude-haiku-4-5-20251001".into(),
                };
                let provider = AnthropicProvider::new(api_key.clone(), base_url.clone());
                let request = CompletionRequest {
                    model,
                    messages: blocks_to_messages(&blocks),
                    tools,
                    max_tokens: Some(u32::MAX),
                    temperature: None,
                    stream: true,
                    reasoning,
                };
                async move { provider.open_turn(request, include_reasoning_payloads).await }
            },
        ));

        (req_tx, resp_rx)
    }

    fn stream(
        &self,
        ctx: StreamContext,
    ) -> Pin<Box<dyn Future<Output = Result<StreamOutput, LlmError>> + Send + '_>> {
        Box::pin(async move {
            let provider = Self::provider_from_config(&ctx.config)?;
            let request = CompletionRequest {
                model: ctx.model,
                messages: blocks_to_messages(&ctx.blocks),
                tools: ctx.tools,
                max_tokens: Some(u32::MAX),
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
            Self::provider_from_config(&config)?.list_models().await
        })
    }
}

/// The net-new thinking ingest (§8.1 prerequisite — the direct Anthropic API
/// previously discarded all reasoning): `content_block_start` type
/// `thinking`, `thinking_delta`, `signature_delta`, and the stop → the
/// signature-carrying ThinkingEnd.
#[cfg(test)]
mod thinking_ingest_fixtures {
    use super::*;
    use serde_json::json;

    fn parse(state: &mut AnthropicSseState, event: Value) -> Vec<StreamEvent> {
        parse_sse_event(&event.to_string(), state)
            .into_iter()
            .map(|r| r.expect("event parses cleanly"))
            .collect()
    }

    fn start_thinking() -> Value {
        json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "thinking", "thinking": "" } })
    }

    fn thinking_delta(text: &str) -> Value {
        json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "thinking_delta", "thinking": text } })
    }

    fn signature_delta(sig: &str) -> Value {
        json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "signature_delta", "signature": sig } })
    }

    fn block_stop() -> Value {
        json!({ "type": "content_block_stop", "index": 0 })
    }

    /// thinking_deltas stream live (no ThinkingStart — lazy block creation);
    /// signature_delta fragments accumulate silently; the stop emits one
    /// ThinkingEnd carrying the assembled signature (§8.4 item 3).
    #[test]
    fn thinking_stream_accumulates_and_ends_with_signature() {
        let mut state = AnthropicSseState::default();
        assert!(parse(&mut state, start_thinking()).is_empty());
        let d1 = parse(&mut state, thinking_delta("weighing "));
        assert!(matches!(d1.as_slice(), [StreamEvent::ThinkingDelta { text }] if text == "weighing "));
        let d2 = parse(&mut state, thinking_delta("options"));
        assert!(matches!(d2.as_slice(), [StreamEvent::ThinkingDelta { text }] if text == "options"));
        assert!(parse(&mut state, signature_delta("sig-part-1/")).is_empty());
        assert!(parse(&mut state, signature_delta("sig-part-2")).is_empty());

        let end = parse(&mut state, block_stop());
        let [StreamEvent::ThinkingEnd { opaque: Some(OpaquePayload::Anthropic { signature }) }] =
            end.as_slice()
        else {
            panic!("expected signature-carrying ThinkingEnd, got {end:?}");
        };
        assert_eq!(signature, "sig-part-1/sig-part-2", "fragments accumulate in order");
    }

    /// A thinking block that never received a signature still finalizes —
    /// ThinkingEnd with no payload (§8.4: NULL kind = no continuity payload).
    #[test]
    fn thinking_without_signature_ends_with_no_payload() {
        let mut state = AnthropicSseState::default();
        parse(&mut state, start_thinking());
        parse(&mut state, thinking_delta("unsigned thought"));
        let end = parse(&mut state, block_stop());
        assert!(matches!(end.as_slice(), [StreamEvent::ThinkingEnd { opaque: None }]));
    }

    /// A stream with no thinking blocks behaves exactly as before the ingest
    /// landed: text streams, a tool lifecycle buffers, message_delta releases
    /// MessageEnd then the buffered tool events — no thinking events at all.
    #[test]
    fn stream_without_thinking_is_unchanged() {
        let mut state = AnthropicSseState::default();
        let text = parse(
            &mut state,
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": "hello" } }),
        );
        assert!(matches!(text.as_slice(), [StreamEvent::TextDelta { text }] if text == "hello"));

        parse(
            &mut state,
            json!({ "type": "content_block_start", "index": 1, "content_block": { "type": "tool_use", "id": "call_1", "name": "search" } }),
        );
        parse(
            &mut state,
            json!({ "type": "content_block_delta", "index": 1, "delta": { "type": "input_json_delta", "partial_json": "{}" } }),
        );
        assert!(parse(&mut state, json!({ "type": "content_block_stop", "index": 1 })).is_empty());

        let end = parse(
            &mut state,
            json!({ "type": "message_delta", "delta": { "stop_reason": "tool_use" }, "usage": { "output_tokens": 7 } }),
        );
        assert!(matches!(
            end.as_slice(),
            [
                StreamEvent::MessageEnd { stop_reason: StopReason::ToolUse, .. },
                StreamEvent::ToolUseStart { .. },
                StreamEvent::ToolUseInputDelta { .. },
                StreamEvent::ToolUseEnd,
            ]
        ));
    }

    /// A thinking turn followed by a tool call: ThinkingEnd fires live at the
    /// thinking block's own stop (never buffered past MessageEnd — ingestion
    /// finalizes on it), while the tool lifecycle stays buffered.
    #[test]
    fn thinking_end_fires_live_before_buffered_tool_events() {
        let mut state = AnthropicSseState::default();
        parse(&mut state, start_thinking());
        parse(&mut state, thinking_delta("plan"));
        parse(&mut state, signature_delta("sig"));
        let end = parse(&mut state, block_stop());
        assert!(matches!(end.as_slice(), [StreamEvent::ThinkingEnd { opaque: Some(_) }]));

        parse(
            &mut state,
            json!({ "type": "content_block_start", "index": 1, "content_block": { "type": "tool_use", "id": "call_1", "name": "search" } }),
        );
        // The tool block's stop buffers ToolUseEnd — the thinking state is
        // already closed, so this cannot emit a second ThinkingEnd.
        let stop = parse(&mut state, json!({ "type": "content_block_stop", "index": 1 }));
        assert!(stop.is_empty());
    }
}

/// §8.3 Anthropic replay: a stored `Anthropic { signature }` payload renders
/// as the native `{type:"thinking", thinking, signature}` wire block, gated
/// on the variant and the §8.5 knob.
#[cfg(test)]
mod anthropic_replay_tests {
    use super::*;

    fn blocks_with_payload(payload: &OpaquePayload) -> Vec<Block> {
        let mut thinking = serde_json::Map::new();
        thinking.insert("content".into(), Value::String("let me think".into()));
        thinking.insert("opaque".into(), serde_json::to_value(payload).unwrap());
        let mut text = serde_json::Map::new();
        text.insert("content".into(), Value::String("the answer".into()));
        let mut tool_call = serde_json::Map::new();
        for (k, v) in [("tool_call_id", "call_1"), ("name", "search"), ("input", "{}")] {
            tool_call.insert(k.into(), Value::String(v.into()));
        }
        vec![
            Block { id: 1, role: Some(ChatRole::Assistant), block_type: "thinking".into(), created_at: String::new(), fields: thinking },
            Block { id: 2, role: Some(ChatRole::Assistant), block_type: "text".into(), created_at: String::new(), fields: text },
            Block { id: 3, role: Some(ChatRole::Assistant), block_type: "tool_call".into(), created_at: String::new(), fields: tool_call },
        ]
    }

    fn wire_for(payload: &OpaquePayload, include: bool) -> (Value, bool) {
        let provider = AnthropicProvider::new("test-key".into(), None);
        let (_, wire, carried) =
            provider.convert_messages(&blocks_to_messages(&blocks_with_payload(payload)), include);
        (serde_json::to_value(&wire).expect("wire serializes"), carried)
    }

    /// Golden: the native thinking block, signature echoed verbatim.
    #[test]
    fn anthropic_payload_renders_native_thinking_block() {
        let (actual, carried) =
            wire_for(&OpaquePayload::Anthropic { signature: "sig-xyz".into() }, true);
        assert!(carried, "the build reports the replayed payload (§8.5)");
        assert_eq!(
            actual[0]["content"][0],
            serde_json::json!({ "type": "thinking", "thinking": "let me think", "signature": "sig-xyz" })
        );
        assert_eq!(actual[0]["content"][1]["type"], "text");
    }

    /// §8.3 variant gate: a foreign-variant payload (OpenAI Responses) on the
    /// Anthropic renderer is OMITTED — the reasoning renders as the plain
    /// text block it always was; the foreign blob never reaches the wire.
    #[test]
    fn foreign_variant_payload_is_omitted() {
        let payload = OpaquePayload::OpenAiResponses {
            item_id: "rs_1".into(),
            encrypted_content: "FOREIGN-BLOB".into(),
        };
        let (actual, carried) = wire_for(&payload, true);
        assert!(!carried);
        assert_eq!(
            actual[0]["content"][0],
            serde_json::json!({ "type": "text", "text": "let me think" })
        );
        assert!(!actual.to_string().contains("FOREIGN-BLOB"));
    }

    /// The §8.5 knob: payloads suppressed ⇒ the payload-free wire, and the
    /// build reports no payloads (no fallback loop is possible).
    #[test]
    fn knob_off_renders_plain_text_and_reports_none() {
        let (actual, carried) =
            wire_for(&OpaquePayload::Anthropic { signature: "sig".into() }, false);
        assert!(!carried);
        assert_eq!(
            actual[0]["content"][0],
            serde_json::json!({ "type": "text", "text": "let me think" })
        );
    }
}

/// Stage-1 neutral-layer golden (§7 / §10.1): a thinking-bearing block set must
/// serialize to byte-identical Anthropic messages wire before and after the
/// `ContentPart::Reasoning` refactor. The literal is the pre-refactor
/// expectation — thinking as a plain `text` content block — which the
/// payload-less reasoning arm of `wire_content_block` must reproduce exactly.
#[cfg(test)]
mod stage1_reasoning_wire_golden {
    use super::*;

    fn block(id: i64, role: Option<ChatRole>, ty: &str, fields: &[(&str, &str)]) -> Block {
        let mut m = serde_json::Map::new();
        for (k, v) in fields {
            m.insert((*k).into(), Value::String((*v).into()));
        }
        Block { id, role, block_type: ty.into(), created_at: String::new(), fields: m }
    }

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

        let provider = AnthropicProvider::new("test-key".into(), None);
        let (system, wire, carried) =
            provider.convert_messages(&blocks_to_messages(&blocks), true);
        assert!(system.is_none());
        assert!(!carried, "no stored payload — nothing replayed");

        let actual = serde_json::to_value(&wire).expect("wire serializes");
        let expected = serde_json::json!([
            {
                "role": "assistant",
                "content": [
                    { "type": "text", "text": "let me think" },
                    { "type": "text", "text": "the answer" },
                    { "type": "tool_use", "id": "call_1", "name": "search", "input": { "q": "x" } }
                ]
            },
            {
                "role": "user",
                "content": [
                    { "type": "tool_result", "tool_use_id": "call_1", "content": "result data" }
                ]
            }
        ]);
        assert_eq!(actual, expected);
    }
}

