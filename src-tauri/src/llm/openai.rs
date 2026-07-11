//! The generic OpenAI-compatible chat-completions base (`/v1/chat/completions`).
//!
//! The OpenAI-branded provider itself moved to the Responses API
//! (`openai_responses.rs`, docs/reasoning-subsystem.md §4) — this module
//! remains as the shared chat-completions machinery for the vendors that
//! speak that wire format: OpenRouter today, Mistral later. It carries no
//! OpenAI-branded knowledge (slug maps live with the branded module).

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

const OPENROUTER_BASE_URL: &str = "https://openrouter.ai/api/v1";
const SSE_DONE: &str = "[DONE]";

/// Vendor seam: translate a selected reasoning level into the wire
/// `reasoning_effort` value. Each vendor module supplies its own exhaustive
/// match (`DECISIONS.md` → "Reasoning Effort"); the chat base defaults to the
/// portable OpenAI-compatible vocabulary.
pub(super) type EffortTranslation = fn(ReasoningLevel) -> Option<String>;

/// Vendor seam: decode one delta's `content` field into stream events. The
/// default handles the OpenAI-compatible plain-string shape
/// ([`decode_string_content`]); a vendor whose content is structured (e.g.
/// typed chunk lists) plugs its own decoder in. Decoders own the
/// reasoning→content boundary via [`SseState::close_reasoning`].
pub(super) type ContentDecoder = fn(&Value, &mut SseState) -> Vec<StreamEvent>;

pub struct OpenAiProvider {
    client: Client,
    api_key: String,
    base_url: String,
    extra_headers: HeaderMap,
    /// Vendor seam: reasoning-level → wire `reasoning_effort` translation.
    effort: EffortTranslation,
    /// Vendor seam: `delta.content` decoder for the SSE parser.
    decoder: ContentDecoder,
    /// Vendor seam: fixed vendor name for listed models. `None` derives the
    /// vendor from the model id (the OpenRouter `vendor/model` convention).
    vendor: Option<&'static str>,
}

use crate::http::retry_after;

impl OpenAiProvider {
    pub fn openrouter(api_key: String, base_url: Option<String>) -> Self {
        let mut headers = HeaderMap::new();
        headers.insert("HTTP-Referer", HeaderValue::from_static("https://ronna-lightspeed.dev"));
        headers.insert("X-Title", HeaderValue::from_static("Ronna Lightspeed"));
        Self::with_headers(api_key, base_url, OPENROUTER_BASE_URL, headers)
    }

    /// The vendor-module extension seam: construct the chat base with a
    /// vendor's default base URL and extra headers. Vendor modules layer
    /// their remaining specifics through the builder seams below.
    pub(super) fn with_headers(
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
            effort: chat_reasoning_effort,
            decoder: decode_string_content,
            vendor: None,
        }
    }

    /// Override the reasoning-level translation (e.g. Mistral's hard binary).
    pub(super) fn effort_translation(mut self, translate: EffortTranslation) -> Self {
        self.effort = translate;
        self
    }

    /// Override the `delta.content` decoder (e.g. Mistral's typed chunks).
    pub(super) fn content_decoder(mut self, decoder: ContentDecoder) -> Self {
        self.decoder = decoder;
        self
    }

    /// Fix the vendor name reported on listed models, for vendors whose model
    /// ids carry no `vendor/` prefix.
    pub(super) fn vendor_label(mut self, label: &'static str) -> Self {
        self.vendor = Some(label);
        self
    }

    fn endpoint(&self) -> String {
        format!("{}/chat/completions", self.base_url)
    }

    pub(super) fn build_request_body(&self, request: &CompletionRequest, stream: bool) -> WireRequest {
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
            // Streaming opts into the terminal usage chunk (§6.3) — without
            // it OpenAI-compatible streams carry no usage at all.
            stream_options: stream.then(|| WireStreamOptions { include_usage: true }),
            reasoning_effort: request.reasoning.and_then(self.effort),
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
        if let Some(label) = self.vendor {
            return label.to_string();
        }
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
        } else {
            // This base is no longer shared with the OpenAI-branded provider
            // (it moved to openai_responses.rs), so the fallback must stay
            // vendor-neutral — a custom-base OpenRouter/Mistral instance is not
            // OpenAI. Provider Module Isolation: no OpenAI-branded string here.
            "Custom".to_string()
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
    /// The caller supplies the per-model mapper, keeping each vendor's
    /// capability extraction (OpenRouter's `reasoning` object, a future
    /// vendor's slug map) at the module boundary rather than flagging the
    /// shared provider.
    pub(super) async fn list_models_with(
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
        // Cross-chunk SSE state: tool events buffered until MessageEnd, the
        // reasoning→content boundary, the deferred MessageEnd, and the
        // vendor's content decoder.
        let state = SseState::with_decoder(self.decoder);

        type Inner = EventStream; // Pin<Box<dyn Stream<Item = Result<StreamEvent, LlmError>> + Send>>

        enum Phase {
            Init(Client, String, String, HeaderMap, WireRequest, SseState),
            Streaming(Inner),
        }

        let lazy = stream::unfold(
            Phase::Init(client, api_key, endpoint, headers, body, state),
            |phase| async move {
                match phase {
                    Phase::Init(client, api_key, endpoint, headers, body, state) => {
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

                        let source = Box::pin(response.bytes_stream().eventsource());
                        let sse = stream::unfold(
                            (source, state, false),
                            |(mut source, mut state, terminated)| async move {
                                if terminated {
                                    return None;
                                }
                                let events: Vec<Result<StreamEvent, LlmError>> = match source.next().await {
                                    Some(Ok(event)) if event.data == SSE_DONE => {
                                        finish_stream(&mut state)
                                    }
                                    Some(Ok(event)) => {
                                        parse_sse_chunk(&event.data, &mut state)
                                    }
                                    Some(Err(e)) => {
                                        warn!("SSE stream error: {e}");
                                        vec![Err(LlmError::Stream(e.to_string()))]
                                    }
                                    // The transport ended without a `[DONE]` line
                                    // (or usage chunk): release any deferred
                                    // MessageEnd so a completed turn is committed,
                                    // not stranded as an uncommitted streaming
                                    // block. `finish_stream` is inert when `[DONE]`
                                    // already released it — no double MessageEnd.
                                    None => {
                                        let drained = finish_stream(&mut state);
                                        return (!drained.is_empty())
                                            .then_some((drained, (source, state, true)));
                                    }
                                };
                                Some((events, (source, state, terminated)))
                            },
                        )
                        .flat_map(stream::iter);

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
pub(super) struct SseState {
    /// Tool events are buffered until the deferred MessageEnd so they emit
    /// after it.
    tool_buffer: Vec<StreamEvent>,
    /// A streaming thinking block is open and not yet finalized. Set when
    /// reasoning is streamed, cleared by the ThinkingEnd emitted at the
    /// reasoning→content boundary.
    reasoning_open: bool,
    /// Stop reason captured at `finish_reason`, held until the terminal usage
    /// chunk (or `[DONE]`) releases the MessageEnd. With
    /// `stream_options.include_usage` the usage arrives one chunk AFTER
    /// finish_reason, so MessageEnd must wait for it.
    pending_stop: Option<StopReason>,
    /// Vendor seam: how this stream's `delta.content` decodes into events.
    decoder: ContentDecoder,
}

impl Default for SseState {
    fn default() -> Self {
        Self::with_decoder(decode_string_content)
    }
}

impl SseState {
    pub(super) fn with_decoder(decoder: ContentDecoder) -> Self {
        Self {
            tool_buffer: Vec::new(),
            reasoning_open: false,
            pending_stop: None,
            decoder,
        }
    }

    /// Mark a streaming thinking block open (reasoning content arrived).
    pub(super) fn open_reasoning(&mut self) {
        self.reasoning_open = true;
    }

    /// Close an open thinking block, yielding the boundary ThinkingEnd exactly
    /// once. Inert when no thinking block is open.
    pub(super) fn close_reasoning(&mut self) -> Option<StreamEvent> {
        if !self.reasoning_open {
            return None;
        }
        self.reasoning_open = false;
        Some(StreamEvent::ThinkingEnd)
    }
}

/// The reasoning ingest probe (§6.1): try `reasoning_details` (OpenRouter's
/// typed array — entries carry `text` or `summary`, both optional: the first
/// streaming chunk may be metadata-only) → `reasoning_content` (the
/// DeepSeek/Fireworks/Kimi-style string) → `reasoning` (the Together/vLLM
/// rename). When `reasoning_details` is present it wins outright — the flat
/// `reasoning` string is a duplicate of it. A vendor that sends none of these
/// (e.g. a non-reasoning OpenAI-compatible model) makes this inert.
/// Returns the concatenated reasoning text, empty if none.
fn reasoning_text(delta: &Value) -> String {
    if let Some(details) = delta["reasoning_details"].as_array() {
        return details
            .iter()
            .filter_map(|d| d["text"].as_str().or_else(|| d["summary"].as_str()))
            .collect();
    }
    if let Some(content) = delta["reasoning_content"].as_str() {
        return content.to_string();
    }
    delta["reasoning"].as_str().unwrap_or_default().to_string()
}

/// The default [`ContentDecoder`]: `delta.content` is a plain string. A
/// reasoning→content boundary finalizes the open thinking block first.
pub(super) fn decode_string_content(content: &Value, state: &mut SseState) -> Vec<StreamEvent> {
    let Some(text) = content.as_str() else {
        return vec![];
    };
    if text.is_empty() {
        return vec![];
    }
    let mut events = vec![];
    events.extend(state.close_reasoning());
    events.push(StreamEvent::TextDelta { text: text.to_string() });
    events
}

/// Read a terminal `usage` object defensively (§6.3): absent/null object ⇒
/// `None`; absent fields ⇒ zero; `reasoning_tokens` stays `Option` — absent
/// means `None`, never a fabricated zero.
fn parse_usage(value: &Value) -> Option<Usage> {
    let usage = value.as_object()?;
    let count = |field: &str| usage.get(field).and_then(Value::as_u64).unwrap_or(0) as u32;
    Some(Usage {
        input_tokens: count("prompt_tokens"),
        output_tokens: count("completion_tokens"),
        reasoning_tokens: usage
            .get("completion_tokens_details")
            .and_then(|details| details["reasoning_tokens"].as_u64())
            .map(|n| n as u32),
    })
}

/// Release the deferred MessageEnd with the given usage, preserving the
/// terminal order: MessageEnd → buffered tool events → ToolUseEnd (for a
/// tool_calls stop). Inert while no finish_reason has been captured — a usage
/// chunk cannot conjure a message end, and a double release is impossible.
fn release_message_end(state: &mut SseState, usage: Usage) -> Vec<Result<StreamEvent, LlmError>> {
    let Some(stop_reason) = state.pending_stop.take() else {
        return vec![];
    };
    let mut events = vec![Ok(StreamEvent::MessageEnd { usage, stop_reason })];
    events.extend(state.tool_buffer.drain(..).map(Ok));
    if stop_reason == StopReason::ToolUse {
        events.push(Ok(StreamEvent::ToolUseEnd));
    }
    events
}

/// Terminal drain at `[DONE]`. A vendor that never sent a usage chunk still
/// gets its MessageEnd here (zeroed usage — the stream terminates, never
/// hangs), followed by any tool events that never saw a finish_reason.
pub(super) fn finish_stream(state: &mut SseState) -> Vec<Result<StreamEvent, LlmError>> {
    let mut events = release_message_end(state, Usage::default());
    events.extend(state.tool_buffer.drain(..).map(Ok));
    events
}

pub(super) fn parse_sse_chunk(data: &str, state: &mut SseState) -> Vec<Result<StreamEvent, LlmError>> {
    let value: Value = match serde_json::from_str(data) {
        Ok(v) => v,
        Err(_) => return vec![],
    };

    // With `stream_options.include_usage`, the terminal usage chunk arrives
    // AFTER the finish_reason chunk, with a `usage` object and EMPTY `choices`
    // — recognize it and release the deferred MessageEnd, don't drop it.
    let Some(choice) = value["choices"].get(0) else {
        return match parse_usage(&value["usage"]) {
            Some(usage) => release_message_end(state, usage),
            None => vec![],
        };
    };
    let delta = &choice["delta"];

    let mut events = vec![];

    // Reasoning precedes content. Emit it first and mark the thinking block open.
    let reasoning = reasoning_text(delta);
    if !reasoning.is_empty() {
        state.open_reasoning();
        events.push(Ok(StreamEvent::ThinkingDelta { text: reasoning }));
    }

    // Content: the vendor decoder maps `delta.content` into text (and, for
    // structured vendors, thinking) events, owning the reasoning→content
    // boundary.
    let decode = state.decoder;
    events.extend(decode(&delta["content"], state).into_iter().map(Ok));

    // Tool calls are buffered until MessageEnd. Their arrival also ends reasoning.
    if let Some(tool_calls) = delta["tool_calls"].as_array() {
        events.extend(state.close_reasoning().map(Ok));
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
    }

    // Finish reason: close reasoning and capture the stop reason, but DEFER
    // MessageEnd — the usage chunk (or `[DONE]`) releases it. A vendor that
    // carries usage on the finish chunk itself releases immediately.
    if let Some(reason) = choice["finish_reason"].as_str() {
        let stop_reason = match reason {
            "tool_calls" => StopReason::ToolUse,
            "length" => StopReason::MaxTokens,
            _ => StopReason::EndTurn,
        };

        events.extend(state.close_reasoning().map(Ok));
        state.pending_stop = Some(stop_reason);

        if let Some(usage) = parse_usage(&value["usage"]) {
            events.extend(release_message_end(state, usage));
        }
    }

    events
}

// --- Wire types for OpenAI API serialization ---

#[derive(Serialize)]
pub(super) struct WireRequest {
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
    stream_options: Option<WireStreamOptions>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_effort: Option<String>,
}

/// Chat-completions streaming opt-ins. `include_usage` requests the terminal
/// usage chunk (§6.3) — sent on every streaming request; a vendor that
/// ignores it simply never sends the chunk and `[DONE]` releases MessageEnd
/// with zeroed usage instead.
#[derive(Serialize)]
struct WireStreamOptions {
    include_usage: bool,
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
pub(super) struct WireModel {
    pub(super) id: String,
    name: Option<String>,
    /// OpenRouter's per-model reasoning descriptor. Absent on chat bases whose
    /// `/models` endpoint carries no capability data (e.g. the OpenAI-branded
    /// Responses module, which uses a base-slug map in `openai_responses.rs`).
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

/// Translate a selected level into the chat-completions `reasoning_effort`
/// value spoken by the OpenAI-compatible vendors on this base (OpenRouter
/// today, Mistral excepted — it owns its own binary translation). Off/Auto/Max
/// have no `reasoning_effort` representation here (and are never advertised
/// through this base), so they map to None — deferring to the model default
/// rather than sending an invalid value. Per-provider exhaustive-match
/// translation is the project contract (`DECISIONS.md` → "Reasoning Effort"):
/// the OpenAI-branded Responses module carries its own copy of this match.
fn chat_reasoning_effort(level: ReasoningLevel) -> Option<String> {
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

/// Build an `OpenAiProvider` from instance config via `ctor` (a vendor
/// module's constructor, e.g. `OpenAiProvider::openrouter`). Single source of
/// truth for reading `api_key`/`base_url` across the fallible operations of
/// the modules on this base. `provider_type` names the provider in the
/// missing-key error.
pub(super) fn provider_from_config(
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
    /// immediately; MessageEnd is deferred to the usage chunk / `[DONE]`.
    #[test]
    fn finish_after_reasoning_emits_thinking_end_then_deferred_message_end() {
        let mut state = SseState::default();
        parse(
            json!({ "choices": [{ "delta": { "reasoning": "thinking" } }] }),
            &mut state,
        );
        let events = parse(
            json!({ "choices": [{ "delta": {}, "finish_reason": "stop" }] }),
            &mut state,
        );
        assert!(matches!(events.as_slice(), [StreamEvent::ThinkingEnd]));

        let done: Vec<StreamEvent> = finish_stream(&mut state)
            .into_iter()
            .map(|r| r.expect("terminal drain is clean"))
            .collect();
        assert!(matches!(done.as_slice(), [StreamEvent::MessageEnd { .. }]));
    }

    /// Probe leg 2 (§6.1): the `reasoning_content` string (DeepSeek/Fireworks
    /// vocabulary) becomes a ThinkingDelta.
    #[test]
    fn reasoning_content_string_becomes_thinking_delta() {
        let mut state = SseState::default();
        let events = parse(
            json!({ "choices": [{ "delta": { "reasoning_content": "mulling" } }] }),
            &mut state,
        );
        assert!(matches!(events.as_slice(), [StreamEvent::ThinkingDelta { text }] if text == "mulling"));
    }

    /// The first OpenRouter `reasoning_details` chunk may be metadata-only —
    /// content fields are optional. No thinking event, no open block.
    #[test]
    fn metadata_only_reasoning_details_chunk_is_inert() {
        let mut state = SseState::default();
        let events = parse(
            json!({ "choices": [{ "delta": { "reasoning_details": [
                { "type": "reasoning.encrypted", "id": "rd_1", "format": "google-gemini-v1" }
            ] } }] }),
            &mut state,
        );
        assert!(events.is_empty());

        // The next content chunk must not emit a spurious ThinkingEnd.
        let next = parse(
            json!({ "choices": [{ "delta": { "content": "answer" } }] }),
            &mut state,
        );
        assert!(matches!(next.as_slice(), [StreamEvent::TextDelta { text }] if text == "answer"));
    }

    /// A delta with none of the probe fields is inert — vendors without
    /// reasoning never trip the probe.
    #[test]
    fn delta_without_reasoning_fields_is_inert() {
        let mut state = SseState::default();
        let events = parse(
            json!({ "choices": [{ "delta": { "role": "assistant" } }] }),
            &mut state,
        );
        assert!(events.is_empty());
    }
}

/// The chat-base usage support (§6.3): `stream_options.include_usage` on every
/// streaming request, and the deferred MessageEnd released by the terminal
/// usage chunk (empty `choices`) or `[DONE]`.
#[cfg(test)]
mod usage_tests {
    use super::*;
    use serde_json::json;

    fn parse(chunk: Value, state: &mut SseState) -> Vec<StreamEvent> {
        parse_sse_chunk(&chunk.to_string(), state)
            .into_iter()
            .map(|r| r.expect("chunk parses cleanly"))
            .collect()
    }

    fn drain(state: &mut SseState) -> Vec<StreamEvent> {
        finish_stream(state)
            .into_iter()
            .map(|r| r.expect("terminal drain is clean"))
            .collect()
    }

    fn request(reasoning: Option<ReasoningLevel>) -> CompletionRequest {
        CompletionRequest {
            model: "test-model".into(),
            messages: vec![],
            tools: vec![],
            max_tokens: None,
            temperature: None,
            stream: true,
            reasoning,
        }
    }

    /// Request golden: every streaming request opts into the terminal usage
    /// chunk; a non-streaming body carries no `stream_options` at all.
    #[test]
    fn streaming_request_sends_include_usage() {
        let provider = OpenAiProvider::openrouter("test-key".into(), None);
        let streaming = serde_json::to_value(provider.build_request_body(&request(None), true))
            .expect("request serializes");
        assert_eq!(streaming["stream_options"], json!({ "include_usage": true }));

        let blocking = serde_json::to_value(provider.build_request_body(&request(None), false))
            .expect("request serializes");
        assert!(blocking.get("stream_options").is_none());
    }

    /// finish_reason defers MessageEnd; the empty-choices usage chunk releases
    /// it carrying real token counts including reasoning_tokens. `[DONE]`
    /// afterwards releases nothing twice.
    #[test]
    fn usage_chunk_releases_deferred_message_end() {
        let mut state = SseState::default();
        parse(json!({ "choices": [{ "delta": { "content": "hi" } }] }), &mut state);

        let finish = parse(
            json!({ "choices": [{ "delta": {}, "finish_reason": "stop" }], "usage": null }),
            &mut state,
        );
        assert!(finish.is_empty(), "MessageEnd is deferred past finish_reason");

        let events = parse(
            json!({ "choices": [], "usage": {
                "prompt_tokens": 12,
                "completion_tokens": 34,
                "completion_tokens_details": { "reasoning_tokens": 7 }
            } }),
            &mut state,
        );
        assert!(matches!(
            events.as_slice(),
            [StreamEvent::MessageEnd { usage, stop_reason: StopReason::EndTurn }]
                if usage.input_tokens == 12
                    && usage.output_tokens == 34
                    && usage.reasoning_tokens == Some(7)
        ));

        assert!(drain(&mut state).is_empty(), "no second MessageEnd at [DONE]");
    }

    /// The terminal event order is pinned across the deferral: MessageEnd →
    /// buffered tool events → ToolUseEnd, with the usage chunk supplying the
    /// counts. An absent `completion_tokens_details` yields None, never zero.
    #[test]
    fn tool_event_order_preserved_across_deferral() {
        let mut state = SseState::default();
        parse(
            json!({ "choices": [{ "delta": { "tool_calls": [
                { "id": "call_1", "function": { "name": "search", "arguments": "" } }
            ] } }] }),
            &mut state,
        );
        parse(
            json!({ "choices": [{ "delta": { "tool_calls": [
                { "function": { "arguments": "{\"q\":1}" } }
            ] } }] }),
            &mut state,
        );

        let finish = parse(
            json!({ "choices": [{ "delta": {}, "finish_reason": "tool_calls" }] }),
            &mut state,
        );
        assert!(finish.is_empty(), "tool events stay buffered until MessageEnd releases");

        let events = parse(
            json!({ "choices": [], "usage": { "prompt_tokens": 1, "completion_tokens": 2 } }),
            &mut state,
        );
        assert!(matches!(
            events.as_slice(),
            [
                StreamEvent::MessageEnd { usage, stop_reason: StopReason::ToolUse },
                StreamEvent::ToolUseStart { id, name },
                StreamEvent::ToolUseInputDelta { json },
                StreamEvent::ToolUseEnd,
            ] if usage.input_tokens == 1
                && usage.reasoning_tokens.is_none()
                && id == "call_1"
                && name == "search"
                && json == "{\"q\":1}"
        ));
    }

    /// A vendor that never sends the usage chunk (include_usage unsupported):
    /// `[DONE]` still releases MessageEnd with zeroed usage — never a hang.
    #[test]
    fn done_without_usage_chunk_still_terminates() {
        let mut state = SseState::default();
        parse(json!({ "choices": [{ "delta": { "content": "hi" } }] }), &mut state);
        let finish = parse(
            json!({ "choices": [{ "delta": {}, "finish_reason": "stop" }] }),
            &mut state,
        );
        assert!(finish.is_empty());

        let done = drain(&mut state);
        assert!(matches!(
            done.as_slice(),
            [StreamEvent::MessageEnd { usage, stop_reason: StopReason::EndTurn }]
                if usage.input_tokens == 0
                    && usage.output_tokens == 0
                    && usage.reasoning_tokens.is_none()
        ));
    }

    /// Transport drop after a deferred finish_reason: the natural end of the
    /// event stream (`source` → `None`) invokes the same terminal drain as
    /// `[DONE]`, so a completed turn's MessageEnd is released and its content is
    /// committed rather than stranded as an uncommitted streaming block. This
    /// pins the exact fallback the stream wiring's `None` arm calls.
    #[test]
    fn transport_end_without_done_releases_deferred_message_end() {
        let mut state = SseState::default();
        parse(json!({ "choices": [{ "delta": { "content": "hi" } }] }), &mut state);
        let finish = parse(
            json!({ "choices": [{ "delta": {}, "finish_reason": "stop" }] }),
            &mut state,
        );
        assert!(finish.is_empty(), "MessageEnd deferred past finish_reason");

        // The transport ends without `[DONE]`; the wiring drains here.
        let drained = drain(&mut state);
        assert!(matches!(
            drained.as_slice(),
            [StreamEvent::MessageEnd { stop_reason: StopReason::EndTurn, .. }]
        ));

        // A stream that already released (via `[DONE]`) drains to nothing — the
        // `None` arm's second call cannot double-emit.
        assert!(drain(&mut state).is_empty(), "no double MessageEnd on transport end");
    }

    /// A vendor that carries usage on the finish_reason chunk itself releases
    /// MessageEnd immediately — no wait for a chunk that will never come.
    #[test]
    fn usage_on_finish_chunk_releases_immediately() {
        let mut state = SseState::default();
        let events = parse(
            json!({ "choices": [{ "delta": {}, "finish_reason": "stop" }], "usage": {
                "prompt_tokens": 5, "completion_tokens": 9
            } }),
            &mut state,
        );
        assert!(matches!(
            events.as_slice(),
            [StreamEvent::MessageEnd { usage, stop_reason: StopReason::EndTurn }]
                if usage.input_tokens == 5 && usage.output_tokens == 9
        ));
        assert!(drain(&mut state).is_empty(), "no second MessageEnd at [DONE]");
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

        let provider = OpenAiProvider::openrouter("test-key".into(), None);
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
