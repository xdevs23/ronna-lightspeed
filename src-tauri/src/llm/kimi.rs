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

use crate::agency::Projection;
use tauri::Manager;
use tracing::{info, warn};

use crate::store::StoreError;

use super::LlmProvider;
use super::provider_module::{self, ProviderModule, StreamContext, StreamOutput};
use super::types::*;

use crate::llm::kimi_oauth::{self, ensure_fresh_token};
use crate::llm::kimi_store::{KimiConfig, KimiStore};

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
    access_token: String,
    base_url: String,
    headers: HeaderMap,
    prompt_cache_key: Option<String>,
    thinking: Option<KimiThinking>,
    reasoning_effort: Option<String>,
}

impl KimiProvider {
    pub fn new(access_token: String, base_url: Option<String>) -> Self {
        let base_url = base_url
            .map(normalize_base_url)
            .unwrap_or_else(|| DEFAULT_BASE_URL.to_string());
        let headers = build_kimi_headers();
        Self {
            client: crate::http::streaming_client(),
            access_token,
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

    /// Build a request directly from blocks, bypassing the generic Message
    /// conversion so we can preserve thinking blocks as reasoning_content.
    fn build_request_from_blocks(
        &self,
        blocks: &[crate::chat::Block],
        model: String,
        tools: Vec<ToolDefinition>,
        stream: bool,
    ) -> WireRequest {
        let thinking_enabled = self.thinking.as_ref().map(|t| t.r#type == "enabled").unwrap_or(false);
        let messages = blocks_to_wire_messages(blocks, thinking_enabled);

        let tools: Vec<WireTool> = tools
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
            model,
            max_tokens: None,
            messages,
            tools: if tools.is_empty() { None } else { Some(tools) },
            temperature: None,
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
                        reasoning_content: None,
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
                            reasoning_content: None,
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
                            reasoning_content: None,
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

/// Convert blocks directly to Kimi WireMessages, preserving thinking blocks
/// as `reasoning_content` on assistant messages. Bypasses the generic
/// render pipeline which merges thinking into text.
fn blocks_to_wire_messages(blocks: &[crate::chat::Block], thinking_enabled: bool) -> Vec<WireMessage> {
    use crate::chat::{Block, Role as ChatRole};

    fn effective_role(block: &Block) -> Option<ChatRole> {
        match block.block_type.as_str() {
            // Unfinalized text/tool-call blocks carry no persistable content.
            // `streaming_thinking`, however, is the only record of reasoning when
            // no finalized `thinking` sibling exists, so it stays in its assistant
            // group as a fallback source for `reasoning_content`.
            "streaming" | "streaming_tool_call" => None,
            "streaming_thinking" => Some(ChatRole::Assistant),
            "tool_result" | "tool_error" => Some(ChatRole::Tool),
            // The date_marker is roleless on the raw block; on the projection
            // axis it is a System line (DECISIONS.md "The Date Marker") — group
            // it with system content so the model learns the current date.
            "date_marker" => Some(ChatRole::System),
            _ => block.role,
        }
    }

    fn str_field<'a>(block: &'a Block, key: &str) -> &'a str {
        block.fields.get(key).and_then(|v| v.as_str()).unwrap_or("")
    }

    let mut wire_messages = Vec::new();
    let mut i = 0;

    while i < blocks.len() {
        let role = match effective_role(&blocks[i]) {
            Some(r) => r,
            None => {
                i += 1;
                continue;
            }
        };
        // Extend the run across same-role blocks, stepping over skippable
        // (`None`) blocks rather than terminating on them — otherwise an
        // unfinalized block (e.g. `streaming_tool_call`) sitting between a
        // `streaming_thinking` and its `tool_call` would split one assistant
        // turn into two messages, stranding the reasoning on the wrong one.
        let start = i;
        let mut end = i;
        while i < blocks.len() {
            match effective_role(&blocks[i]) {
                Some(r) if r == role => {
                    i += 1;
                    end = i;
                }
                None => i += 1,
                Some(_) => break,
            }
        }
        let group = &blocks[start..end];

        match role {
            ChatRole::System => {
                let text: Vec<String> = group
                    .iter()
                    .filter_map(|b| match b.block_type.as_str() {
                        "text" | "system_prompt" => Some(str_field(b, "content").to_string()),
                        // The line is the block's own projection, never a
                        // duplicated format string.
                        "date_marker" => crate::agency::BlockKind::from_block(b).llm_text(),
                        _ => None,
                    })
                    .collect();
                if !text.is_empty() {
                    wire_messages.push(WireMessage {
                        role: "system".to_string(),
                        content: Some(text.join("\n\n")),
                        reasoning_content: None,
                        tool_calls: None,
                        tool_call_id: None,
                    });
                }
            }
            ChatRole::User => {
                let text: Vec<String> = group
                    .iter()
                    .filter_map(|b| match b.block_type.as_str() {
                        "text" => Some(str_field(b, "content").to_string()),
                        "quote" => Some(format!("> {}", str_field(b, "text"))),
                        "code" => {
                            let lang = b.fields.get("language").and_then(|v| v.as_str()).unwrap_or("");
                            Some(format!("```{lang}\n{}\n```", str_field(b, "content")))
                        }
                        _ => None,
                    })
                    .collect();
                if !text.is_empty() {
                    wire_messages.push(WireMessage {
                        role: "user".to_string(),
                        content: Some(text.join("\n\n")),
                        reasoning_content: None,
                        tool_calls: None,
                        tool_call_id: None,
                    });
                }
            }
            ChatRole::Tool => {
                for block in group {
                    let content = match block.block_type.as_str() {
                        "tool_result" => str_field(block, "content").to_string(),
                        "tool_error" => str_field(block, "error").to_string(),
                        _ => continue,
                    };
                    let tool_call_id = str_field(block, "tool_call_id");
                    if tool_call_id.is_empty() {
                        tracing::warn!(block_id = block.id, block_type = %block.block_type, "tool result block missing tool_call_id, skipping");
                        continue;
                    }
                    wire_messages.push(WireMessage {
                        role: "tool".to_string(),
                        content: Some(content),
                        reasoning_content: None,
                        tool_calls: None,
                        tool_call_id: Some(tool_call_id.to_string()),
                    });
                }
            }
            ChatRole::Assistant => {
                let mut text_parts = Vec::new();
                let mut reasoning_parts = Vec::new();
                let mut streaming_reasoning_parts = Vec::new();
                let mut tool_calls = Vec::new();

                for block in group {
                    match block.block_type.as_str() {
                        "text" => text_parts.push(str_field(block, "content").to_string()),
                        "thinking" => {
                            reasoning_parts.push(str_field(block, "content").to_string())
                        }
                        "streaming_thinking" => {
                            streaming_reasoning_parts.push(str_field(block, "content").to_string())
                        }
                        "tool_call" => {
                            let input = str_field(block, "input");
                            let input_value = serde_json::from_str(input)
                                .unwrap_or(Value::String(input.to_string()));
                            tool_calls.push(WireToolCall {
                                id: str_field(block, "tool_call_id").to_string(),
                                r#type: "function".to_string(),
                                function: WireToolCallFunction {
                                    name: str_field(block, "name").to_string(),
                                    arguments: serde_json::to_string(&input_value)
                                        .unwrap_or_default(),
                                },
                            });
                        }
                        _ => {}
                    }
                }

                // Reasoning priority: finalized `thinking` blocks are authoritative.
                // Fall back to `streaming_thinking` when the turn was never finalized
                // (e.g. interrupted streams or pre-finalization conversations) so the
                // reasoning is still sent faithfully rather than discarded.
                let reasoning_content = if !reasoning_parts.is_empty() {
                    Some(reasoning_parts.join("\n\n"))
                } else if !streaming_reasoning_parts.is_empty() {
                    Some(streaming_reasoning_parts.join("\n\n"))
                } else if thinking_enabled {
                    // The provider requires reasoning_content when thinking is on, but
                    // none exists for this turn — emit empty to satisfy the contract.
                    Some(String::new())
                } else {
                    None
                };

                // An assistant message is only valid with content or tool calls;
                // reasoning_content is a rider on those, never a payload on its own
                // (a lone thinking block would otherwise become an empty message
                // the provider rejects).
                if !text_parts.is_empty() || !tool_calls.is_empty() {
                    wire_messages.push(WireMessage {
                        role: "assistant".to_string(),
                        content: if text_parts.is_empty() {
                            None
                        } else {
                            Some(text_parts.join("\n\n"))
                        },
                        reasoning_content,
                        tool_calls: if tool_calls.is_empty() {
                            None
                        } else {
                            Some(tool_calls)
                        },
                        tool_call_id: None,
                    });
                }
            }
        }
    }

    wire_messages
}

fn retry_after(response: &reqwest::Response) -> Option<u64> {
    response
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok())
}

impl KimiProvider {
    /// Fetch and parse the raw `/models` payload, retaining capability fields.
    /// Shared by `list_models` (sparse projection) and reasoning extraction.
    async fn fetch_wire_models(&self) -> Result<Vec<WireModel>, LlmError> {
        let url = format!("{}/models", self.base_url);
        info!(url, "fetching kimi model list");

        let response = self
            .client
            .get(&url)
            .bearer_auth(&self.access_token)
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
        Ok(wire.data)
    }

}

/// Derive reasoning levels from a model's self-described thinking support.
/// `supports_thinking_type` is primary (`only` = always-on, no "off"; `both`
/// = toggleable, offers "off"; `no` = none); `supports_reasoning` is the
/// toggleable fallback. Kimi accepts the effort tiers low/medium/high.
fn kimi_reasoning(model: &WireModel) -> ReasoningCapability {
    use ReasoningLevel::*;
    let always_on = || ReasoningCapability::new(vec![Low, Medium, High]);
    let toggleable = || ReasoningCapability::new(vec![Off, Low, Medium, High]);

    match model.supports_thinking_type.as_deref() {
        Some("no") => ReasoningCapability::default(),
        Some("only") => always_on(),
        Some("both") => toggleable(),
        // No thinking-type signal: fall back to the boolean — reasoning
        // present means toggleable, absent/false means none.
        _ if model.supports_reasoning == Some(true) => toggleable(),
        _ => ReasoningCapability::default(),
    }
}

impl LlmProvider for KimiProvider {
    async fn list_models(&self) -> Result<Vec<ModelInfo>, LlmError> {
        let mut models: Vec<ModelInfo> = self
            .fetch_wire_models()
            .await?
            .into_iter()
            .map(|m| ModelInfo {
                reasoning: kimi_reasoning(&m),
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
        self.execute_request(body).await
    }
}

impl KimiProvider {
    /// Stream directly from blocks, preserving thinking content as reasoning_content.
    async fn stream_from_blocks(
        &self,
        blocks: Vec<crate::chat::Block>,
        model: String,
        tools: Vec<ToolDefinition>,
    ) -> Result<EventStream, LlmError> {
        let body = self.build_request_from_blocks(&blocks, model.clone(), tools, true);
        self.execute_request(body).await
    }

    /// Shared HTTP request and SSE parsing pipeline.
    async fn execute_request(&self, body: WireRequest) -> Result<EventStream, LlmError> {
        let client = self.client.clone();
        let access_token = self.access_token.clone();
        let endpoint = self.endpoint();
        let headers = self.headers.clone();

        type Inner = EventStream;

        enum Phase {
            Init(Client, String, String, HeaderMap, Box<WireRequest>),
            Streaming(Inner),
        }

        let lazy = stream::unfold(
            Phase::Init(client, access_token, endpoint, headers, Box::new(body)),
            |phase| async move {
                match phase {
                    Phase::Init(client, access_token, endpoint, headers, body) => {
                        let result = client
                            .post(&endpoint)
                            .bearer_auth(&access_token)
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

    // reasoning_content precedes content in the stream. Handle both if present
    // in the same delta by returning both events.
    let mut events = vec![];

    if let Some(reasoning) = delta["reasoning_content"].as_str()
        && !reasoning.is_empty()
    {
        events.push(Ok(StreamEvent::ThinkingDelta {
            text: reasoning.to_string(),
        }));
    }

    if let Some(content) = delta["content"].as_str()
        && !content.is_empty()
    {
        events.push(Ok(StreamEvent::TextDelta {
            text: content.to_string(),
        }));
    }

    if !events.is_empty() {
        return events;
    }

    // Tool calls are buffered until MessageEnd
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
    reasoning_content: Option<String>,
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
    /// `"only"` (always thinking), `"both"` (toggleable), or `"no"`. The
    /// primary reasoning signal in the native `/v1/models` response.
    #[serde(default)]
    supports_thinking_type: Option<String>,
    /// Fallback when `supports_thinking_type` is absent: whether the model
    /// reasons at all (treated as toggleable).
    #[serde(default)]
    supports_reasoning: Option<bool>,
}

// ─── URL normalization ───────────────────────────────────────────────────────

fn normalize_base_url(url: String) -> String {
    let trimmed = url.trim_end_matches('/');
    if trimmed.ends_with("/v1") {
        trimmed.to_string()
    } else {
        format!("{}/v1", trimmed)
    }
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

    let id = uuid::Uuid::new_v4().to_string().replace('-', "");
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(&path, &id);
    id
}

// ─── Config helpers ──────────────────────────────────────────────────────────

/// Translate a selected reasoning level into Kimi's wire shape: a `thinking`
/// type and an optional `reasoning_effort`. Kimi accepts only low/medium/high
/// efforts, so minimal collapses to low and xhigh/max to high.
fn kimi_options_for_level(level: ReasoningLevel) -> (Option<KimiThinking>, Option<String>) {
    use ReasoningLevel::*;
    let enabled = || Some(KimiThinking { r#type: "enabled".to_string() });
    match level {
        Off => (Some(KimiThinking { r#type: "disabled".to_string() }), None),
        Auto => (None, None),
        Minimal | Low => (enabled(), Some("low".to_string())),
        Medium => (enabled(), Some("medium".to_string())),
        High | XHigh | Max => (enabled(), Some("high".to_string())),
    }
}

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
    store: KimiStore,
    app: tauri::AppHandle,
}

impl KimiModule {
    pub async fn new(tx: crate::store::StoreTx, app: tauri::AppHandle) -> Self {
        let store = KimiStore::new(tx)
            .await
            .expect("kimi oauth domain migration failed");
        Self {
            store,
            app,
        }
    }

    /// Build a provider from config, refreshing the token if needed.
    async fn build_provider(&self, config: &Value) -> Result<KimiProvider, LlmError> {
        let base_url = config["base_url"].as_str().map(String::from);
        let access_token = config["access_token"].as_str().map(String::from);
        let refresh_token = config["refresh_token"].as_str().map(String::from);
        let expires_at = config["expires_at"].as_i64();

        let (token, _, _) = ensure_fresh_token(access_token, refresh_token, expires_at)
            .await
            .map_err(|e: kimi_oauth::OAuthError| {
                if matches!(e, kimi_oauth::OAuthError::SessionExpired) {
                    LlmError::Config(
                        "Kimi session expired. Please open Settings → Providers → Kimi and sign in again.".to_string(),
                    )
                } else {
                    LlmError::Config(e.to_string())
                }
            })?;

        let (thinking, reasoning_effort) = resolve_kimi_options(config);
        Ok(KimiProvider::new(token, base_url)
            .with_thinking(thinking)
            .with_reasoning_effort(reasoning_effort))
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
        "Kimi K2 models via OpenAI-compatible API with OAuth device flow"
    }

    fn get_config(&self, provider_id: String) -> Pin<Box<dyn Future<Output = Result<Option<Value>, StoreError>> + Send + '_>> {
        Box::pin(async move {
            let config = self.store.get_config(provider_id).await?;
            Ok(config.map(|c| serde_json::to_value(c).unwrap()))
        })
    }

    fn save_config(&self, provider_id: String, config: Value) -> Pin<Box<dyn Future<Output = Result<(), StoreError>> + Send + '_>> {
        Box::pin(async move {
            let typed: KimiConfig = serde_json::from_value(config)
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

    fn bind(&self, conversation_id: i64, provider_id: String, config: serde_json::Value) -> (ProviderTx, ProviderRx) {
        let (req_tx, req_rx) = tokio::sync::mpsc::unbounded_channel();
        let (resp_tx, resp_rx) = tokio::sync::mpsc::unbounded_channel();
        let (thinking, reasoning_effort) = resolve_kimi_options(&config);
        let store = self.store.clone();

        tokio::spawn(provider_module::run_http_bind_loop(
            req_rx,
            resp_tx,
            move |blocks, selector, tools, reasoning| {
                let model = match selector {
                    super::types::ModelSelector::Specific(m) => m,
                    super::types::ModelSelector::Lightweight => "kimi-for-coding".into(),
                };

                let base_url = config["base_url"].as_str().map(String::from);
                let access_token = config["access_token"].as_str().map(String::from);
                let refresh_token = config["refresh_token"].as_str().map(String::from);
                let expires_at = config["expires_at"].as_i64();
                // The conversation's selected level overrides the config default.
                let (thinking, reasoning_effort) = match reasoning {
                    Some(level) => kimi_options_for_level(level),
                    None => (thinking.clone(), reasoning_effort.clone()),
                };
                let provider_id = provider_id.clone();
                let store = store.clone();
                let config_clone = config.clone();

                async move {
                    let original_refresh = refresh_token.clone();
                    let (token, new_refresh, new_expires) = ensure_fresh_token(access_token, refresh_token, expires_at)
                        .await
                        .map_err(|e: kimi_oauth::OAuthError| {
                            if matches!(e, kimi_oauth::OAuthError::SessionExpired) {
                                LlmError::Config(
                                    "Kimi session expired. Please open Settings → Providers → Kimi and sign in again.".to_string(),
                                )
                            } else {
                                LlmError::Config(e.to_string())
                            }
                        })?;

                    // Persist refreshed tokens if they changed
                    if new_refresh != original_refresh || new_expires != expires_at {
                        let mut updated = config_clone.clone();
                        if let Some(ref rt) = new_refresh {
                            updated["refresh_token"] = serde_json::Value::String(rt.clone());
                        }
                        if let Some(exp) = new_expires {
                            updated["expires_at"] = serde_json::Value::Number(exp.into());
                        }
                        match serde_json::from_value::<KimiConfig>(updated) {
                            Ok(typed) => {
                                if let Err(e) = store.save_config(provider_id, typed).await {
                                    tracing::warn!(error = %e, "failed to persist refreshed oauth tokens");
                                }
                            }
                            Err(e) => {
                                tracing::warn!(error = %e, "failed to deserialize updated config for persistence");
                            }
                        }
                    }

                    let provider = KimiProvider::new(token, base_url)
                        .with_conversation_id(conversation_id)
                        .with_thinking(thinking)
                        .with_reasoning_effort(reasoning_effort);

                    provider.stream_from_blocks(blocks, model, tools).await
                }
            },
        ));

        (req_tx, resp_rx)
    }

    fn stream(
        &self,
        ctx: StreamContext,
    ) -> Pin<Box<dyn Future<Output = Result<StreamOutput, LlmError>> + Send + '_>> {
        Box::pin(async move {
            let provider = self.build_provider(&ctx.config).await?;
            let events = provider.stream_from_blocks(ctx.blocks, ctx.model, ctx.tools).await?;
            Ok(StreamOutput { events })
        })
    }

    fn list_models(
        &self,
        config: Value,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<ModelInfo>, LlmError>> + Send + '_>> {
        Box::pin(async move {
            let provider = self.build_provider(&config).await?;
            provider.list_models().await
        })
    }

    fn auth_start(&self, _config: Value) -> Pin<Box<dyn Future<Output = Result<Value, LlmError>> + Send + '_>> {
        Box::pin(async move {
            let auth = kimi_oauth::start_device_auth()
                .await
                .map_err(|e| LlmError::Config(e.to_string()))?;
            Ok(serde_json::json!({
                "verification_uri": auth.verification_uri,
                "verification_uri_complete": auth.verification_uri_complete,
                "user_code": auth.user_code,
                "expires_in": auth.expires_in,
                "interval": auth.interval,
                "device_code": auth.device_code,
            }))
        })
    }

    fn auth_poll(&self, config: Value, poll_data: Value) -> Pin<Box<dyn Future<Output = Result<Value, LlmError>> + Send + '_>> {
        Box::pin(async move {
            let device = kimi_oauth::DeviceAuth {
                device_code: poll_data["device_code"].as_str().unwrap_or("").to_string(),
                user_code: poll_data["user_code"].as_str().unwrap_or("").to_string(),
                verification_uri: poll_data["verification_uri"].as_str().unwrap_or("").to_string(),
                verification_uri_complete: poll_data["verification_uri_complete"].as_str().map(String::from),
                expires_in: poll_data["expires_in"].as_u64().unwrap_or(600),
                interval: poll_data["interval"].as_u64().unwrap_or(5),
            };

            let tokens = kimi_oauth::poll_device_token(&device)
                .await
                .map_err(|e| LlmError::Config(e.to_string()))?;
            let expires_at = chrono::Utc::now().timestamp_millis() + (tokens.expires_in as i64 * 1000);

            let mut config: KimiConfig = serde_json::from_value(config)
                .map_err(|e| LlmError::Config(e.to_string()))?;
            config.access_token = Some(tokens.access_token);
            config.refresh_token = Some(tokens.refresh_token);
            config.expires_at = Some(expires_at);

            Ok(serde_json::to_value(config).unwrap())
        })
    }

    fn model_selector_action(
        &self,
        provider_id: String,
    ) -> Pin<Box<dyn Future<Output = Result<Option<provider_module::ModelSelectorAction>, LlmError>> + Send + '_>> {
        Box::pin(async move {
            let config = match self.store.get_config(provider_id.clone()).await {
                Ok(Some(c)) => c,
                _ => return Ok(None),
            };

            let Some(refresh_token) = config.refresh_token.as_ref().filter(|t| !t.is_empty()) else {
                return Ok(Some(provider_module::ModelSelectorAction {
                    label: "Sign in".to_string(),
                    disabled: false,
                    loading: false,
                }));
            };

            // Attempt token refresh. If it succeeds, persist the new tokens.
            match kimi_oauth::do_refresh_token(refresh_token).await {
                Ok(tokens) => {
                    let expires_at = chrono::Utc::now().timestamp_millis() + (tokens.expires_in as i64 * 1000);
                    let updated = KimiConfig {
                        access_token: Some(tokens.access_token),
                        refresh_token: Some(tokens.refresh_token),
                        expires_at: Some(expires_at),
                        ..config
                    };
                    if let Err(e) = self.store.save_config(provider_id, updated).await {
                        tracing::warn!(error = %e, "failed to persist refreshed tokens in model_selector_action");
                    }
                    Ok(None)
                }
                Err(e) => {
                    tracing::warn!(error = %e, "token refresh failed in model_selector_action");
                    Ok(Some(provider_module::ModelSelectorAction {
                        label: "Sign in".to_string(),
                        disabled: false,
                        loading: false,
                    }))
                }
            }
        })
    }

    fn on_model_selector_action_clicked(
        &self,
        provider_id: String,
    ) -> Pin<Box<dyn Future<Output = Result<Option<Value>, LlmError>> + Send + '_>> {
        Box::pin(async move {
            let mut config = match self.store.get_config(provider_id.clone()).await {
                Ok(Some(c)) => c,
                _ => return Err(LlmError::Config("Provider config not found".into())),
            };

            // Clear stale tokens.
            config.access_token = None;
            config.refresh_token = None;
            config.expires_at = None;

            self.store.save_config(provider_id.clone(), config.clone()).await
                .map_err(|e| LlmError::Config(e.to_string()))?;

            // Emit event to frontend to show auth dialog.
            let bus = self.app.state::<std::sync::Arc<crate::turns::EventBus>>();
            bus.send(crate::chat::BusEvent::ShowProviderDialog {
                provider_id: provider_id.clone(),
                provider_type: "kimi-for-coding".to_string(),
                dialog: "auth".to_string(),
            });

            Ok(None)
        })
    }
}

#[cfg(test)]
mod wire_message_tests {
    use super::*;
    use crate::chat::{Block, Role};

    fn block(id: i64, role: Role, block_type: &str, fields: &[(&str, &str)]) -> Block {
        let mut map = serde_json::Map::new();
        for (k, v) in fields {
            map.insert((*k).into(), Value::String((*v).into()));
        }
        Block {
            id,
            role: Some(role),
            block_type: block_type.into(),
            created_at: String::new(),
            fields: map,
        }
    }

    /// The exact layout that produced the production 400: an unfinalized
    /// `streaming_thinking`, then a `streaming_tool_call`, then the finalized
    /// `tool_call` — all one assistant turn. The reasoning must ride on the
    /// same message as the tool call.
    #[test]
    fn streaming_thinking_survives_as_reasoning_on_tool_call() {
        let blocks = vec![
            block(1, Role::User, "text", &[("content", "hi")]),
            block(2, Role::Assistant, "streaming_thinking", &[("content", "let me think")]),
            block(3, Role::Assistant, "streaming_tool_call", &[("tool_call_id", "t1"), ("name", "run")]),
            block(4, Role::Assistant, "tool_call", &[("tool_call_id", "t1"), ("name", "run"), ("input", "{}")]),
        ];
        let wire = blocks_to_wire_messages(&blocks, true);

        assert_eq!(wire.len(), 2, "user + single assistant message");
        let assistant = &wire[1];
        assert_eq!(assistant.role, "assistant");
        assert_eq!(assistant.reasoning_content.as_deref(), Some("let me think"));
        assert!(assistant.tool_calls.as_ref().is_some_and(|t| t.len() == 1));
    }

    /// The date_marker (roleless on the raw block) projects as a System line
    /// and joins the system message so the Kimi model learns the current date
    /// (DECISIONS.md "The Date Marker").
    #[test]
    fn date_marker_joins_the_system_message() {
        let marker = Block {
            id: 2,
            role: None,
            block_type: "date_marker".into(),
            created_at: String::new(),
            fields: {
                let mut m = serde_json::Map::new();
                m.insert("date".into(), Value::String("2026-07-12".into()));
                m
            },
        };
        let blocks = vec![
            block(1, Role::System, "system_prompt", &[("content", "be terse")]),
            marker,
            block(3, Role::User, "text", &[("content", "hi")]),
        ];
        let wire = blocks_to_wire_messages(&blocks, false);

        assert_eq!(wire[0].role, "system");
        assert_eq!(
            wire[0].content.as_deref(),
            Some("be terse\n\nCurrent date: 2026-07-12 (Sunday)"),
            "the projected date line joins the system content"
        );
    }

    /// A finalized `thinking` block is authoritative and wins over any
    /// `streaming_thinking` left in the same turn.
    #[test]
    fn finalized_thinking_preferred_over_streaming() {
        let blocks = vec![
            block(1, Role::Assistant, "streaming_thinking", &[("content", "partial")]),
            block(2, Role::Assistant, "thinking", &[("content", "final reasoning")]),
            block(3, Role::Assistant, "text", &[("content", "answer")]),
        ];
        let wire = blocks_to_wire_messages(&blocks, true);

        assert_eq!(wire.len(), 1);
        assert_eq!(wire[0].reasoning_content.as_deref(), Some("final reasoning"));
        assert_eq!(wire[0].content.as_deref(), Some("answer"));
    }

    /// Thinking enabled but no reasoning of any kind: the provider contract
    /// requires the field, so we emit an empty string.
    #[test]
    fn empty_reasoning_when_thinking_enabled_and_none_present() {
        let blocks = vec![
            block(1, Role::Assistant, "tool_call", &[("tool_call_id", "t1"), ("name", "run"), ("input", "{}")]),
        ];
        let wire = blocks_to_wire_messages(&blocks, true);

        assert_eq!(wire.len(), 1);
        assert_eq!(wire[0].reasoning_content.as_deref(), Some(""));
    }

    /// Thinking disabled and no reasoning: omit the field entirely.
    #[test]
    fn no_reasoning_field_when_thinking_disabled() {
        let blocks = vec![
            block(1, Role::Assistant, "text", &[("content", "plain answer")]),
        ];
        let wire = blocks_to_wire_messages(&blocks, false);

        assert_eq!(wire.len(), 1);
        assert!(wire[0].reasoning_content.is_none());
    }

    /// A lone reasoning block (no text/tool_calls) must never become a
    /// standalone assistant message — reasoning_content is a rider, not a
    /// payload — regardless of whether thinking is enabled.
    #[test]
    fn lone_reasoning_is_dropped() {
        let streaming = vec![block(1, Role::Assistant, "streaming_thinking", &[("content", "orphan")])];
        assert!(blocks_to_wire_messages(&streaming, false).is_empty());
        assert!(blocks_to_wire_messages(&streaming, true).is_empty());

        let finalized = vec![block(1, Role::Assistant, "thinking", &[("content", "orphan")])];
        assert!(blocks_to_wire_messages(&finalized, true).is_empty());
    }

    /// Stage-1 neutral-layer golden (§7 / §10.1): the `ContentPart::Reasoning`
    /// arm of `convert_messages` must fold into assistant `content` byte-for-byte
    /// identically to a `Text` part of the same text — i.e. no wire change.
    #[test]
    fn reasoning_part_folds_identically_to_text() {
        let provider = KimiProvider::new("test-token".into(), None);

        let with_reasoning = vec![Message {
            role: super::Role::Assistant,
            content: MessageContent::Parts(vec![
                ContentPart::Reasoning { text: "let me think".into(), opaque: None },
                ContentPart::Text { text: "the answer".into() },
            ]),
        }];
        let with_text = vec![Message {
            role: super::Role::Assistant,
            content: MessageContent::Parts(vec![
                ContentPart::Text { text: "let me think".into() },
                ContentPart::Text { text: "the answer".into() },
            ]),
        }];

        let reasoning_wire =
            serde_json::to_value(provider.convert_messages(&with_reasoning)).unwrap();
        let text_wire = serde_json::to_value(provider.convert_messages(&with_text)).unwrap();
        assert_eq!(reasoning_wire, text_wire);

        assert_eq!(
            reasoning_wire,
            serde_json::json!([{ "role": "assistant", "content": "let me think\nthe answer" }])
        );
    }
}
