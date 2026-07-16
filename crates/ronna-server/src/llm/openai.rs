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

/// Vendor seam: build the opaque continuity payload for the `ThinkingEnd`
/// that closes a thinking run (§8.4 item 3). The chat-base default drains any
/// captured `reasoning_details` entries into `OpaquePayload::OpenRouter`
/// (`None` when the stream carried none — chat completions has no other echo
/// mechanism, §8.1); Mistral overrides with its unit tag, §8.3 — the stored
/// thinking text itself is that vendor's payload.
pub(super) type ThinkingEndPayload = fn(&mut SseState) -> Option<OpaquePayload>;

/// One ordered text-bearing part of an assistant group, handed to the vendor
/// content encoder: plain text, or reasoning that was not already replayed
/// through a sibling wire field (OpenRouter's `reasoning_details`).
pub(super) enum AssistantTextPart<'a> {
    Text(&'a str),
    Reasoning {
        text: &'a str,
        opaque: Option<&'a OpaquePayload>,
    },
}

impl AssistantTextPart<'_> {
    pub(super) fn text(&self) -> &str {
        match self {
            Self::Text(text) | Self::Reasoning { text, .. } => text,
        }
    }
}

/// Vendor seam: assemble an assistant group's ordered text/reasoning parts
/// into the wire `content`, replaying vendor-native payloads. Returns the
/// content plus whether a payload was actually replayed (§8.5 reporting).
/// The default folds everything into the joined text string — the correct
/// degradation for absent, foreign-variant, or knob-suppressed payloads (§7).
pub(super) type AssistantContentEncoder =
    for<'a> fn(&[AssistantTextPart<'a>], bool) -> (Option<WireMessageContent>, bool);

pub struct OpenAiProvider {
    client: Client,
    api_key: String,
    base_url: String,
    extra_headers: HeaderMap,
    /// Vendor seam: reasoning-level → wire `reasoning_effort` translation.
    effort: EffortTranslation,
    /// Vendor seam: `delta.content` decoder for the SSE parser.
    decoder: ContentDecoder,
    /// Vendor seam: opaque payload for a closing thinking run (§8.4).
    thinking_payload: ThinkingEndPayload,
    /// Vendor seam: assistant `content` assembly, incl. native reasoning
    /// replay (§8.3 — e.g. Mistral's typed ThinkChunk array).
    assistant_content: AssistantContentEncoder,
    /// Whether this endpoint accepts the `reasoning_details` echo on
    /// assistant request messages (§8.1 — OpenRouter documents it as required
    /// for Claude tool-call continuity; other chat surfaces do not speak it).
    details_echo: bool,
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
        let mut provider = Self::with_headers(api_key, base_url, OPENROUTER_BASE_URL, headers);
        // OpenRouter speaks the reasoning_details echo (§8.1) — replay the
        // stored entries on assistant messages, format-gated per §8.3.
        provider.details_echo = true;
        provider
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
            thinking_payload: drain_reasoning_details_payload,
            assistant_content: fold_assistant_content,
            details_echo: false,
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

    /// Override the ThinkingEnd payload capture (e.g. Mistral's unit tag).
    pub(super) fn thinking_end_payload(mut self, payload: ThinkingEndPayload) -> Self {
        self.thinking_payload = payload;
        self
    }

    /// Override the assistant `content` assembly (e.g. Mistral's typed-chunk
    /// reasoning replay).
    pub(super) fn assistant_content_encoder(mut self, encoder: AssistantContentEncoder) -> Self {
        self.assistant_content = encoder;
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

    /// Build the wire request. `include_reasoning_payloads` is the §8.5 knob:
    /// `false` short-circuits every reasoning replay to "omit" (text folds
    /// instead, §7). The returned bool reports whether any payload was
    /// actually replayed — the fallback trigger condition.
    pub(super) fn build_request_body(
        &self,
        request: &CompletionRequest,
        stream: bool,
        include_reasoning_payloads: bool,
    ) -> (WireRequest, bool) {
        let (messages, carried_payloads) =
            self.convert_messages(&request.messages, include_reasoning_payloads);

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

        let body = WireRequest {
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
        };
        (body, carried_payloads)
    }

    fn convert_messages(
        &self,
        messages: &[Message],
        include_reasoning_payloads: bool,
    ) -> (Vec<WireMessage>, bool) {
        let mut wire_messages = Vec::new();
        let mut carried_payloads = false;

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
                        content: Some(WireMessageContent::Text(text.clone())),
                        tool_calls: None,
                        tool_call_id: None,
                        reasoning_details: None,
                    });
                }
                MessageContent::Parts(parts) => {
                    let mut content_parts: Vec<AssistantTextPart> = Vec::new();
                    let mut details: Vec<WireReasoningDetail> = Vec::new();
                    let mut tool_calls = Vec::new();
                    let mut tool_results = Vec::new();

                    for part in parts {
                        match part {
                            ContentPart::Text { text } => {
                                content_parts.push(AssistantTextPart::Text(text));
                            }
                            ContentPart::Reasoning { text, opaque } => {
                                // §8.3 gate: only the OpenRouter variant replays
                                // here, only on an endpoint that echoes
                                // reasoning_details, and only while the §8.5
                                // knob admits payloads. Everything else — a
                                // foreign variant included — is OMITTED, never
                                // adapted: the text folds into content instead.
                                if include_reasoning_payloads
                                    && self.details_echo
                                    && let Some(OpaquePayload::OpenRouter { entries }) = opaque
                                {
                                    let rebuilt = rebuild_reasoning_details(entries);
                                    if !rebuilt.is_empty() {
                                        details.extend(rebuilt);
                                        carried_payloads = true;
                                        continue;
                                    }
                                }
                                content_parts.push(AssistantTextPart::Reasoning {
                                    text,
                                    opaque: opaque.as_ref(),
                                });
                            }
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

                    let (content, chunk_payloads) =
                        (self.assistant_content)(&content_parts, include_reasoning_payloads);
                    carried_payloads |= chunk_payloads;

                    if content.is_some() || !tool_calls.is_empty() || !details.is_empty() {
                        wire_messages.push(WireMessage {
                            role: "assistant".to_string(),
                            content,
                            tool_calls: if tool_calls.is_empty() {
                                None
                            } else {
                                Some(tool_calls)
                            },
                            tool_call_id: None,
                            reasoning_details: if details.is_empty() {
                                None
                            } else {
                                Some(details)
                            },
                        });
                    }

                    for (tool_call_id, content) in tool_results {
                        wire_messages.push(WireMessage {
                            role: "tool".to_string(),
                            content: Some(WireMessageContent::Text(content)),
                            tool_calls: None,
                            tool_call_id: Some(tool_call_id),
                            reasoning_details: None,
                        });
                    }
                }
            }
        }

        (wire_messages, carried_payloads)
    }

}

/// The default [`AssistantContentEncoder`]: fold every part's text into one
/// joined string — reasoning that reaches here has no natively replayable
/// payload (§7 degradation), so it renders exactly as it always did.
pub(super) fn fold_assistant_content(
    parts: &[AssistantTextPart<'_>],
    _include_reasoning_payloads: bool,
) -> (Option<WireMessageContent>, bool) {
    if parts.is_empty() {
        return (None, false);
    }
    let text = parts.iter().map(AssistantTextPart::text).collect::<Vec<_>>().join("\n");
    (Some(WireMessageContent::Text(text)), false)
}

/// Rebuild stored sidecar entries into the wire `reasoning_details` array in
/// position order, SKIPPING ONLY entries where `entry_type ==
/// "reasoning.encrypted"` AND `upstream_format == "google-gemini-v1"` — the
/// exact §8.1 400-hazard predicate. A Gemini `reasoning.text` entry survives;
/// every other format replays verbatim.
fn rebuild_reasoning_details(entries: &[ReasoningDetailEntry]) -> Vec<WireReasoningDetail> {
    entries
        .iter()
        .filter(|e| {
            !(e.entry_type == "reasoning.encrypted" && e.upstream_format == "google-gemini-v1")
        })
        .map(|e| {
            let mut detail = WireReasoningDetail {
                r#type: e.entry_type.clone(),
                id: e.entry_id.clone(),
                format: e.upstream_format.clone(),
                index: e.index,
                text: None,
                summary: None,
                data: None,
                signature: e.signature.clone(),
            };
            // The content column holds whichever field the entry type carries
            // (§6.1); a metadata-only entry (empty content) rebuilds bare.
            if !e.content.is_empty() {
                match e.entry_type.as_str() {
                    "reasoning.summary" => detail.summary = Some(e.content.clone()),
                    "reasoning.encrypted" => detail.data = Some(e.content.clone()),
                    _ => detail.text = Some(e.content.clone()),
                }
            }
            detail
        })
        .collect()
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
        Ok(self.open_turn(request, true).await?.events)
    }
}

impl OpenAiProvider {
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
            "openai stream request"
        );
        debug!(body = ?serde_json::to_string(&request.messages), "request messages");

        let (body, carried_payloads) =
            self.build_request_body(&request, true, include_reasoning_payloads);
        let client = self.client.clone();
        let api_key = self.api_key.clone();
        let endpoint = self.endpoint();
        let headers = self.extra_headers.clone();
        // Cross-chunk SSE state: tool events buffered until MessageEnd, the
        // reasoning→content boundary, the deferred MessageEnd, and the
        // vendor's content decoder + ThinkingEnd payload capture.
        let state = SseState::new(self.decoder, self.thinking_payload);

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

        Ok(provider_module::OpenedTurn {
            events: Box::pin(lazy),
            carried_payloads,
        })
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
    /// Every `reasoning_details` entry streamed so far (§8.4 item 3 capture):
    /// all three entry types, order-preserving, content fields optional. The
    /// ThinkingEnd payload capture drains them; inert for vendors that never
    /// send the field.
    reasoning_details: Vec<ReasoningDetailEntry>,
    /// The last `reasoning.summary` entry `index` seen (§5.2.1 joiner).
    /// Successive summary parts stream with NO separator on the wire — the
    /// section boundary is only visible as an index bump, so the joiner
    /// prefixes a blank line there. Chat completions has a single reasoning
    /// stream per turn, so one last-index suffices (no per-item keying, unlike
    /// the Responses parser's parallel items).
    last_summary_index: Option<u64>,
    /// Stop reason captured at `finish_reason`, held until the terminal usage
    /// chunk (or `[DONE]`) releases the MessageEnd. With
    /// `stream_options.include_usage` the usage arrives one chunk AFTER
    /// finish_reason, so MessageEnd must wait for it.
    pending_stop: Option<StopReason>,
    /// Vendor seam: how this stream's `delta.content` decodes into events.
    decoder: ContentDecoder,
    /// Vendor seam: the ThinkingEnd payload for a closing thinking run.
    thinking_payload: ThinkingEndPayload,
}

impl Default for SseState {
    fn default() -> Self {
        Self::new(decode_string_content, drain_reasoning_details_payload)
    }
}

impl SseState {
    pub(super) fn new(decoder: ContentDecoder, thinking_payload: ThinkingEndPayload) -> Self {
        Self {
            tool_buffer: Vec::new(),
            reasoning_open: false,
            reasoning_details: Vec::new(),
            last_summary_index: None,
            pending_stop: None,
            decoder,
            thinking_payload,
        }
    }

    /// Mark a streaming thinking block open (reasoning content arrived).
    pub(super) fn open_reasoning(&mut self) {
        self.reasoning_open = true;
    }

    /// Close an open thinking block, yielding the boundary ThinkingEnd exactly
    /// once — carrying the vendor's captured continuity payload (§8.4 item 3).
    /// Inert when no thinking block is open.
    pub(super) fn close_reasoning(&mut self) -> Option<StreamEvent> {
        if !self.reasoning_open {
            return None;
        }
        self.reasoning_open = false;
        let capture = self.thinking_payload;
        Some(StreamEvent::ThinkingEnd { opaque: capture(self) })
    }

    /// Capture one streamed `reasoning_details` entry, decomposed into its
    /// relational form (§7): position preserves array order for the verbatim
    /// rebuild; `content` holds whichever field the entry type carries (empty
    /// for a metadata-only chunk); `upstream_format` defaults to the
    /// documented `unknown` discriminator.
    fn capture_reasoning_detail(&mut self, entry: &Value) {
        let entry_type = entry["type"].as_str().unwrap_or_default().to_string();
        let content = match entry_type.as_str() {
            "reasoning.summary" => entry["summary"].as_str(),
            "reasoning.encrypted" => entry["data"].as_str(),
            _ => entry["text"].as_str(),
        }
        .unwrap_or_default()
        .to_string();
        self.reasoning_details.push(ReasoningDetailEntry {
            position: self.reasoning_details.len() as u32,
            entry_type,
            entry_id: entry["id"].as_str().map(str::to_string),
            upstream_format: entry["format"].as_str().unwrap_or("unknown").to_string(),
            index: entry["index"].as_u64().map(|i| i as u32),
            content,
            signature: entry["signature"].as_str().map(str::to_string),
        });
    }
}

/// The default [`ThinkingEndPayload`]: drain the captured `reasoning_details`
/// entries into the OpenRouter payload variant — `None` when the stream never
/// carried the field (plain chat completions has no echo mechanism, §8.1).
fn drain_reasoning_details_payload(state: &mut SseState) -> Option<OpaquePayload> {
    if state.reasoning_details.is_empty() {
        return None;
    }
    Some(OpaquePayload::OpenRouter { entries: state.reasoning_details.drain(..).collect() })
}

/// Join successive `reasoning.summary` parts of the turn's single reasoning
/// stream: prefix a blank line when the summary `index` bumps to a new
/// section — mirroring `openai_responses.rs::joined_summary_delta`, keyed on
/// the entry `index` rather than the Responses `summary_index`. The wire
/// concatenates parts with no separator, so the section boundary is only the
/// index change; without the break a following bold section header glues onto
/// the prior part's last line. The first summary delta records its index
/// without a prefix.
fn joined_summary_delta(state: &mut SseState, index: Option<u64>, text: &str) -> String {
    let index = index.unwrap_or(0);
    match state.last_summary_index {
        Some(last) => {
            state.last_summary_index = Some(index);
            if last != index { format!("\n\n{text}") } else { text.to_string() }
        }
        None => {
            state.last_summary_index = Some(index);
            text.to_string()
        }
    }
}

/// The reasoning ingest probe (§6.1), routing each detail entry's DISPLAY text
/// by its structural `entry_type` (§5.2.1 — the two channels are distinct):
/// - `reasoning.summary` → [`StreamEvent::ThinkingSummaryDelta`], the lossy
///   display-only summary channel (o-series/gpt-5 via OpenRouter, upstream
///   `azure-openai-responses-v1`); section-joined on the entry `index`.
/// - `reasoning.text` (and any other type carrying `text`) →
///   [`StreamEvent::ThinkingDelta`], verbatim reasoning (Anthropic-via-
///   OpenRouter, signature-bearing).
/// - `reasoning.encrypted` → NO display text — opaque continuity only.
///
/// Probe precedence is unchanged: `reasoning_details` (typed array) →
/// `reasoning_content` (string) → `reasoning` (string); when
/// `reasoning_details` is present it wins outright. The two bare-field legs
/// are verbatim-CoT vendors (Kimi/DeepSeek-style `reasoning_content`,
/// Together/vLLM `reasoning`) and stay `ThinkingDelta`. Inert for a vendor
/// that sends none of these.
///
/// Every `reasoning_details` entry is CAPTURED into the state (§8.4 item 3)
/// UNCHANGED — including metadata-only and encrypted ones — using the SAME
/// `entry_type` read the routing does (one discipline, not a second parser),
/// so the closing ThinkingEnd carries the full, byte-identical echo payload.
/// Routing only chooses which StreamEvent carries the display text. Returns
/// the reasoning events in wire order, empty if none.
fn ingest_reasoning(delta: &Value, state: &mut SseState) -> Vec<StreamEvent> {
    if let Some(details) = delta["reasoning_details"].as_array() {
        let mut events = Vec::new();
        for entry in details {
            match entry["type"].as_str().unwrap_or_default() {
                "reasoning.summary" => {
                    if let Some(text) = entry["summary"].as_str().filter(|t| !t.is_empty()) {
                        let text = joined_summary_delta(state, entry["index"].as_u64(), text);
                        events.push(StreamEvent::ThinkingSummaryDelta { text });
                    }
                }
                // The encrypted continuity blob carries no display text — it is
                // captured for replay only, exactly as before.
                "reasoning.encrypted" => {}
                // reasoning.text, and any unrecognized type carrying `text`.
                _ => {
                    if let Some(text) = entry["text"].as_str().filter(|t| !t.is_empty()) {
                        events.push(StreamEvent::ThinkingDelta { text: text.to_string() });
                    }
                }
            }
            state.capture_reasoning_detail(entry);
        }
        return events;
    }
    if let Some(content) = delta["reasoning_content"].as_str() {
        return if content.is_empty() {
            vec![]
        } else {
            vec![StreamEvent::ThinkingDelta { text: content.to_string() }]
        };
    }
    match delta["reasoning"].as_str() {
        Some(text) if !text.is_empty() => vec![StreamEvent::ThinkingDelta { text: text.to_string() }],
        _ => vec![],
    }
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

    // Reasoning precedes content. Each detail entry's text is routed by its
    // type (§5.2.1): verbatim → ThinkingDelta, summary → the display-only
    // ThinkingSummaryDelta channel. EITHER channel opens the thinking block —
    // ingestion lazily creates it on the first delta of either.
    let reasoning_events = ingest_reasoning(delta, state);
    if !reasoning_events.is_empty() {
        state.open_reasoning();
        events.extend(reasoning_events.into_iter().map(Ok));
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
    content: Option<WireMessageContent>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_calls: Option<Vec<WireToolCall>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_call_id: Option<String>,
    /// The verbatim reasoning echo (§8.1/§8.3): stored `reasoning_details`
    /// entries rebuilt in position order, Gemini-encrypted entries filtered.
    /// Only populated on endpoints with `details_echo`.
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_details: Option<Vec<WireReasoningDetail>>,
}

/// A message's `content`: chat-completions content is legitimately
/// `string | array` on the OpenAI-compatible surface. The base only ever
/// constructs `Text`; `Chunks` is an opaque pass-through a vendor module
/// injects via its `AssistantContentEncoder` (§8.3 wire-shape note).
#[derive(Serialize)]
#[serde(untagged)]
pub(super) enum WireMessageContent {
    Text(String),
    Chunks(Vec<Value>),
}

/// One rebuilt `reasoning_details` entry (§6.1 variants): exactly one of
/// `text`/`summary`/`data` is populated per the entry type; `signature` rides
/// on `reasoning.text` entries that carried one.
#[derive(Serialize)]
struct WireReasoningDetail {
    r#type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    format: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    index: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    data: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    signature: Option<String>,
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

/// The `ModelSelector::Lightweight` slug for OpenRouter — cheap background
/// work (title derivation). Must be a CURRENT, live listing: its
/// predecessor, `google/gemini-2.0-flash-001`, was DELISTED and 404'd every
/// fulfillment ("No endpoints found"), a deterministic failure the retry
/// loop then hammered. Verified live against
/// `https://openrouter.ai/api/v1/models` on 2026-07-12.
pub(crate) const OPENROUTER_LIGHTWEIGHT_MODEL: &str = "google/gemini-3.1-flash-lite";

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

        tokio::spawn(provider_module::run_http_bind_loop_with_replay(
            req_rx,
            resp_tx,
            move |blocks, selector, tools, reasoning, include_reasoning_payloads| {
                let model = match selector {
                    super::types::ModelSelector::Specific(m) => m,
                    super::types::ModelSelector::Lightweight => OPENROUTER_LIGHTWEIGHT_MODEL.into(),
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
mod lightweight_model_tests {
    use super::*;

    /// Pins the Lightweight slug. If this changes, RE-VERIFY the new slug is
    /// listed by `https://openrouter.ai/api/v1/models` (public, no key)
    /// before landing it — a delisted slug fails every background
    /// fulfillment deterministically. Current value verified live on
    /// 2026-07-12.
    #[test]
    fn lightweight_slug_is_the_verified_live_listing() {
        assert_eq!(OPENROUTER_LIGHTWEIGHT_MODEL, "google/gemini-3.1-flash-lite");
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

    /// The `delta.reasoning_details` array routes each entry's text by its
    /// structural type (§5.2.1): `reasoning.text` → verbatim ThinkingDelta,
    /// `reasoning.summary` → the display-only ThinkingSummaryDelta channel; an
    /// empty entry emits nothing. Both channels stream in wire order and open
    /// the thinking block.
    #[test]
    fn reasoning_details_route_text_and_summary_to_distinct_channels() {
        let mut state = SseState::default();
        let events = parse(
            json!({ "choices": [{ "delta": { "reasoning_details": [
                { "type": "reasoning.text", "text": "step one " },
                { "type": "reasoning.summary", "summary": "step two" },
                { "type": "reasoning.text", "text": "" },
            ] } }] }),
            &mut state,
        );
        assert!(matches!(
            events.as_slice(),
            [
                StreamEvent::ThinkingDelta { text: verbatim },
                StreamEvent::ThinkingSummaryDelta { text: summary },
            ] if verbatim == "step one " && summary == "step two"
        ));
        assert!(state.reasoning_open, "either channel opens the thinking block");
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
            [StreamEvent::ThinkingEnd { .. }, StreamEvent::TextDelta { text }] if text == "answer"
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
        assert!(matches!(events.as_slice(), [StreamEvent::ThinkingEnd { .. }]));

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

    /// §8.4 item 3 capture: every streamed `reasoning_details` entry — all
    /// three types, metadata-only chunks included — is decomposed in order
    /// onto the boundary ThinkingEnd's OpenRouter payload, with content
    /// slotted per entry type and the signature preserved.
    #[test]
    fn reasoning_details_entries_are_captured_onto_thinking_end() {
        let mut state = SseState::default();
        parse(
            json!({ "choices": [{ "delta": { "reasoning_details": [
                { "type": "reasoning.text", "id": "rd_1", "format": "anthropic-claude-v1",
                  "index": 0, "text": "step one", "signature": "sig-1" },
                { "type": "reasoning.summary", "format": "openai-responses-v1", "summary": "a summary" },
            ] } }] }),
            &mut state,
        );
        parse(
            json!({ "choices": [{ "delta": { "reasoning_details": [
                { "type": "reasoning.encrypted", "id": "rd_3", "format": "google-gemini-v1", "data": "AAAA" }
            ] } }] }),
            &mut state,
        );

        let events = parse(
            json!({ "choices": [{ "delta": { "content": "answer" } }] }),
            &mut state,
        );
        let [StreamEvent::ThinkingEnd { opaque: Some(OpaquePayload::OpenRouter { entries }) }, StreamEvent::TextDelta { .. }] =
            events.as_slice()
        else {
            panic!("expected ThinkingEnd with OpenRouter payload, got {events:?}");
        };

        assert_eq!(entries.len(), 3, "all entries captured, encrypted included");
        assert_eq!(
            entries[0],
            ReasoningDetailEntry {
                position: 0,
                entry_type: "reasoning.text".into(),
                entry_id: Some("rd_1".into()),
                upstream_format: "anthropic-claude-v1".into(),
                index: Some(0),
                content: "step one".into(),
                signature: Some("sig-1".into()),
            }
        );
        assert_eq!(entries[1].entry_type, "reasoning.summary");
        assert_eq!(entries[1].content, "a summary");
        assert_eq!(entries[1].entry_id, None);
        assert_eq!(entries[2].entry_type, "reasoning.encrypted");
        assert_eq!(entries[2].content, "AAAA");
        assert_eq!(entries[2].position, 2, "array order preserved across chunks");
    }

    /// A stream without `reasoning_details` (flat `reasoning` string only)
    /// closes with NO payload — plain chat completions has no echo (§8.1).
    #[test]
    fn flat_reasoning_string_closes_with_no_payload() {
        let mut state = SseState::default();
        parse(
            json!({ "choices": [{ "delta": { "reasoning": "pondering" } }] }),
            &mut state,
        );
        let events = parse(
            json!({ "choices": [{ "delta": { "content": "answer" } }] }),
            &mut state,
        );
        assert!(matches!(
            events.as_slice(),
            [StreamEvent::ThinkingEnd { opaque: None }, StreamEvent::TextDelta { .. }]
        ));
    }

    /// The live OpenRouter shape (ledger evidence, `azure-openai-responses-v1`):
    /// OpenAI-model reasoning arrives as MANY `reasoning.summary` detail deltas,
    /// one summary token per chunk. Each routes to the display-only
    /// ThinkingSummaryDelta channel — never ThinkingDelta — so the summary can
    /// NEVER land in block content. The trailing `reasoning.encrypted` entry
    /// contributes no display text but is captured; the content boundary closes
    /// with the OpenRouter opaque payload holding every entry verbatim.
    #[test]
    fn openrouter_summary_deltas_stream_the_summary_channel_only() {
        let mut state = SseState::default();

        let first = parse(
            json!({ "choices": [{ "delta": { "reasoning_details": [
                { "type": "reasoning.summary", "format": "azure-openai-responses-v1",
                  "index": 0, "summary": "**Weighing options**\n\nI" }
            ] } }] }),
            &mut state,
        );
        assert!(matches!(
            first.as_slice(),
            [StreamEvent::ThinkingSummaryDelta { text }] if text == "**Weighing options**\n\nI"
        ));
        assert!(state.reasoning_open, "the summary channel opens the thinking block");

        let second = parse(
            json!({ "choices": [{ "delta": { "reasoning_details": [
                { "type": "reasoning.summary", "format": "azure-openai-responses-v1",
                  "index": 0, "summary": " compare." }
            ] } }] }),
            &mut state,
        );
        assert!(matches!(
            second.as_slice(),
            [StreamEvent::ThinkingSummaryDelta { text }] if text == " compare."
        ));

        // The encrypted continuity entry emits no display text, but IS captured.
        let encrypted = parse(
            json!({ "choices": [{ "delta": { "reasoning_details": [
                { "type": "reasoning.encrypted", "id": "rs_1",
                  "format": "azure-openai-responses-v1", "index": 0, "data": "BLOB" }
            ] } }] }),
            &mut state,
        );
        assert!(encrypted.is_empty(), "encrypted entries carry no display text");

        // The answer boundary closes with the OpenRouter payload carrying every
        // entry (both summaries + the encrypted blob) in position order.
        let content = parse(
            json!({ "choices": [{ "delta": { "content": "answer" } }] }),
            &mut state,
        );
        let [StreamEvent::ThinkingEnd { opaque: Some(OpaquePayload::OpenRouter { entries }) }, StreamEvent::TextDelta { .. }] =
            content.as_slice()
        else {
            panic!("expected ThinkingEnd with OpenRouter payload, got {content:?}");
        };
        assert_eq!(entries.len(), 3, "all entries captured, encrypted included");
        assert_eq!(entries[0].entry_type, "reasoning.summary");
        assert_eq!(entries[0].content, "**Weighing options**\n\nI");
        assert_eq!(entries[2].entry_type, "reasoning.encrypted");
        assert_eq!(entries[2].content, "BLOB");
    }

    /// Anthropic-via-OpenRouter: `reasoning.text` entries (signature-bearing)
    /// stay VERBATIM — routed to ThinkingDelta, landing in block content, so
    /// the classic thinking treatment still applies. The signature rides the
    /// captured payload unchanged.
    #[test]
    fn openrouter_signed_text_deltas_stay_verbatim() {
        let mut state = SseState::default();
        let events = parse(
            json!({ "choices": [{ "delta": { "reasoning_details": [
                { "type": "reasoning.text", "format": "anthropic-claude-v1",
                  "index": 0, "text": "let me reason", "signature": "sig-1" }
            ] } }] }),
            &mut state,
        );
        assert!(matches!(
            events.as_slice(),
            [StreamEvent::ThinkingDelta { text }] if text == "let me reason"
        ));
    }

    /// A MIXED turn — verbatim `reasoning.text` and lossy `reasoning.summary`
    /// entries in the same wire array — fills BOTH channels in order: verbatim
    /// to ThinkingDelta, summary to ThinkingSummaryDelta. Downstream ingestion
    /// accumulates them on one streaming block (separate content/summary
    /// columns).
    #[test]
    fn mixed_text_and_summary_details_fill_both_channels() {
        let mut state = SseState::default();
        let events = parse(
            json!({ "choices": [{ "delta": { "reasoning_details": [
                { "type": "reasoning.text", "index": 0, "text": "verbatim chain" },
                { "type": "reasoning.summary", "index": 0, "summary": "the gist" }
            ] } }] }),
            &mut state,
        );
        assert!(matches!(
            events.as_slice(),
            [
                StreamEvent::ThinkingDelta { text: verbatim },
                StreamEvent::ThinkingSummaryDelta { text: summary },
            ] if verbatim == "verbatim chain" && summary == "the gist"
        ));
    }

    /// The §5.2.1 joiner (chat-base mirror of openai_responses.rs): a summary
    /// `index` bump marks a new section, so the first delta of the new section
    /// gets a blank line prefixed (the wire glues parts with no separator).
    /// Deltas WITHIN one section join verbatim.
    #[test]
    fn summary_index_bump_prefixes_a_blank_line() {
        let mut state = SseState::default();

        let sec0 = parse(
            json!({ "choices": [{ "delta": { "reasoning_details": [
                { "type": "reasoning.summary", "index": 0, "summary": "**First**" }
            ] } }] }),
            &mut state,
        );
        assert!(matches!(
            sec0.as_slice(),
            [StreamEvent::ThinkingSummaryDelta { text }] if text == "**First**"
        ), "the opening section is not prefixed");

        // Same section (index 0 again) — no prefix.
        let sec0_more = parse(
            json!({ "choices": [{ "delta": { "reasoning_details": [
                { "type": "reasoning.summary", "index": 0, "summary": " continues" }
            ] } }] }),
            &mut state,
        );
        assert!(matches!(
            sec0_more.as_slice(),
            [StreamEvent::ThinkingSummaryDelta { text }] if text == " continues"
        ));

        // Index bump to a new section — the first delta gets the blank line.
        let sec1 = parse(
            json!({ "choices": [{ "delta": { "reasoning_details": [
                { "type": "reasoning.summary", "index": 1, "summary": "**Second**" }
            ] } }] }),
            &mut state,
        );
        assert!(matches!(
            sec1.as_slice(),
            [StreamEvent::ThinkingSummaryDelta { text }] if text == "\n\n**Second**"
        ), "a new summary section is separated by a blank line");

        // WIRE SAFETY: the joiner's blank-line prefix is a DISPLAY-only concern.
        // The captured echo payload must record each entry's RAW wire text —
        // `capture_reasoning_detail` re-reads `entry["summary"]`, never the
        // joined display string — so the boundary-crossing section's opaque
        // content stays free of the `\n\n` prefix. Guards a future refactor that
        // might accidentally feed the joined text into the capture.
        let content = parse(
            json!({ "choices": [{ "delta": { "content": "answer" } }] }),
            &mut state,
        );
        let [StreamEvent::ThinkingEnd { opaque: Some(OpaquePayload::OpenRouter { entries }) }, StreamEvent::TextDelta { .. }] =
            content.as_slice()
        else {
            panic!("expected ThinkingEnd with OpenRouter payload, got {content:?}");
        };
        assert_eq!(entries.len(), 3, "all three summary entries captured");
        assert_eq!(entries[0].content, "**First**");
        assert_eq!(entries[1].content, " continues");
        assert_eq!(
            entries[2].content, "**Second**",
            "the boundary-crossing entry's captured content has NO joiner prefix"
        );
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
        let streaming = serde_json::to_value(provider.build_request_body(&request(None), true, true).0)
            .expect("request serializes");
        assert_eq!(streaming["stream_options"], json!({ "include_usage": true }));

        let blocking = serde_json::to_value(provider.build_request_body(&request(None), false, true).0)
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

    /// Parallel tool calls: N buffered `ToolUseStart`/`ToolUseInputDelta`
    /// pairs are released by a SINGLE terminal `ToolUseEnd`. This is the
    /// exact cardinality ingestion's multi-call finalizer relies on (a
    /// second Start is a distinct sibling, not a duplicate) — pinning it
    /// here guards the D3 fix against a provider-side regression.
    #[test]
    fn parallel_tool_calls_share_one_terminal_end() {
        let mut state = SseState::default();
        parse(
            json!({ "choices": [{ "delta": { "tool_calls": [
                { "index": 0, "id": "call_a", "function": { "name": "search", "arguments": "{\"q\":1}" } }
            ] } }] }),
            &mut state,
        );
        parse(
            json!({ "choices": [{ "delta": { "tool_calls": [
                { "index": 1, "id": "call_b", "function": { "name": "fetch", "arguments": "{\"u\":2}" } }
            ] } }] }),
            &mut state,
        );
        parse(json!({ "choices": [{ "delta": {}, "finish_reason": "tool_calls" }] }), &mut state);

        let events = parse(
            json!({ "choices": [], "usage": { "prompt_tokens": 1, "completion_tokens": 2 } }),
            &mut state,
        );
        assert!(matches!(
            events.as_slice(),
            [
                StreamEvent::MessageEnd { stop_reason: StopReason::ToolUse, .. },
                StreamEvent::ToolUseStart { id: a_id, .. },
                StreamEvent::ToolUseInputDelta { .. },
                StreamEvent::ToolUseStart { id: b_id, .. },
                StreamEvent::ToolUseInputDelta { .. },
                StreamEvent::ToolUseEnd,
            ] if a_id == "call_a" && b_id == "call_b"
        ), "two Starts, one terminal End: {events:?}");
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

/// §8.3 OpenRouter replay: stored `reasoning_details` entries rebuild onto
/// the assistant request message in position order, gated on the variant, the
/// exact Gemini-encrypted filter predicate, and the §8.5 knob.
#[cfg(test)]
mod openrouter_replay_tests {
    use super::*;
    use crate::chat::{Block, Role as ChatRole};
    use serde_json::json;

    fn entry(position: u32, entry_type: &str, format: &str, content: &str) -> ReasoningDetailEntry {
        ReasoningDetailEntry {
            position,
            entry_type: entry_type.into(),
            entry_id: Some(format!("rd_{position}")),
            upstream_format: format.into(),
            index: Some(position),
            content: content.into(),
            signature: None,
        }
    }

    /// A tool-bearing turn whose thinking block carries a stored OpenRouter
    /// payload — mirroring exactly what the store read-back (§8.4 item 6)
    /// places on the block's `opaque` field.
    fn blocks_with_payload(payload: &OpaquePayload) -> Vec<Block> {
        let mut thinking = serde_json::Map::new();
        thinking.insert("content".into(), Value::String("let me think".into()));
        thinking.insert("opaque".into(), serde_json::to_value(payload).unwrap());
        let mut tool_call = serde_json::Map::new();
        for (k, v) in [("tool_call_id", "call_1"), ("name", "search"), ("input", "{}")] {
            tool_call.insert(k.into(), Value::String(v.into()));
        }
        let mut text = serde_json::Map::new();
        text.insert("content".into(), Value::String("the answer".into()));
        vec![
            Block { id: 1, role: Some(ChatRole::Assistant), block_type: "thinking".into(), created_at: String::new(), fields: thinking },
            Block { id: 2, role: Some(ChatRole::Assistant), block_type: "text".into(), created_at: String::new(), fields: text },
            Block { id: 3, role: Some(ChatRole::Assistant), block_type: "tool_call".into(), created_at: String::new(), fields: tool_call },
        ]
    }

    fn assistant_message(provider: &OpenAiProvider, payload: &OpaquePayload, include: bool) -> (Value, bool) {
        let messages = super::super::render::blocks_to_messages(&blocks_with_payload(payload));
        let (wire, carried) = provider.convert_messages(&messages, include);
        (serde_json::to_value(&wire).expect("wire serializes"), carried)
    }

    /// Golden: the rebuilt array preserves entry order and every documented
    /// field, the reasoning text is carried by the details (not duplicated
    /// into `content`), and the build reports the payload.
    #[test]
    fn openrouter_payload_rebuilds_reasoning_details_in_order() {
        let payload = OpaquePayload::OpenRouter {
            entries: vec![
                ReasoningDetailEntry {
                    position: 0,
                    entry_type: "reasoning.text".into(),
                    entry_id: Some("rd_0".into()),
                    upstream_format: "anthropic-claude-v1".into(),
                    index: Some(0),
                    content: "step one".into(),
                    signature: Some("sig-1".into()),
                },
                entry(1, "reasoning.summary", "openai-responses-v1", "a summary"),
                entry(2, "reasoning.encrypted", "anthropic-claude-v1", "AAAA"),
            ],
        };
        let provider = OpenAiProvider::openrouter("test-key".into(), None);
        let (actual, carried) = assistant_message(&provider, &payload, true);
        assert!(carried, "the build reports the replayed payload (§8.5)");

        let expected = json!([{
            "role": "assistant",
            "content": "the answer",
            "tool_calls": [{
                "id": "call_1",
                "type": "function",
                "function": { "name": "search", "arguments": "{}" }
            }],
            "reasoning_details": [
                { "type": "reasoning.text", "id": "rd_0", "format": "anthropic-claude-v1",
                  "index": 0, "text": "step one", "signature": "sig-1" },
                { "type": "reasoning.summary", "id": "rd_1", "format": "openai-responses-v1",
                  "index": 1, "summary": "a summary" },
                { "type": "reasoning.encrypted", "id": "rd_2", "format": "anthropic-claude-v1",
                  "index": 2, "data": "AAAA" }
            ]
        }]);
        assert_eq!(actual, expected);
    }

    /// The §8.1 hazard filter, exact predicate: a `reasoning.encrypted` +
    /// `google-gemini-v1` entry is dropped; a Gemini `reasoning.text` entry
    /// SURVIVES; order of the survivors is intact.
    #[test]
    fn gemini_encrypted_entries_filtered_gemini_text_survives() {
        let payload = OpaquePayload::OpenRouter {
            entries: vec![
                entry(0, "reasoning.text", "google-gemini-v1", "gemini thought"),
                entry(1, "reasoning.encrypted", "google-gemini-v1", "POISON"),
                entry(2, "reasoning.encrypted", "anthropic-claude-v1", "SAFE"),
            ],
        };
        let provider = OpenAiProvider::openrouter("test-key".into(), None);
        let (actual, carried) = assistant_message(&provider, &payload, true);
        assert!(carried);

        let details = &actual[0]["reasoning_details"];
        assert_eq!(details.as_array().unwrap().len(), 2);
        assert_eq!(details[0]["text"], "gemini thought", "Gemini reasoning.text survives");
        assert_eq!(details[1]["data"], "SAFE");
        assert!(
            !details.to_string().contains("POISON"),
            "the Gemini-encrypted 400-hazard entry is dropped"
        );
    }

    /// A payload whose every entry is filtered replays nothing: the reasoning
    /// text folds back into content and no payload is reported (§8.5 interplay).
    #[test]
    fn fully_filtered_payload_degrades_to_text_fold() {
        let payload = OpaquePayload::OpenRouter {
            entries: vec![entry(0, "reasoning.encrypted", "google-gemini-v1", "POISON")],
        };
        let provider = OpenAiProvider::openrouter("test-key".into(), None);
        let (actual, carried) = assistant_message(&provider, &payload, true);
        assert!(!carried, "nothing replayed ⇒ no payload reported");
        assert_eq!(actual[0]["content"], "let me think\nthe answer");
        assert!(actual[0].get("reasoning_details").is_none());
    }

    /// §8.3 variant gate: a foreign-variant payload (Anthropic) on the
    /// OpenRouter renderer is OMITTED — the text folds, nothing is adapted.
    #[test]
    fn foreign_variant_payload_is_omitted() {
        let payload = OpaquePayload::Anthropic { signature: "sig".into() };
        let provider = OpenAiProvider::openrouter("test-key".into(), None);
        let (actual, carried) = assistant_message(&provider, &payload, true);
        assert!(!carried);
        assert_eq!(actual[0]["content"], "let me think\nthe answer");
        assert!(actual[0].get("reasoning_details").is_none());
        assert!(!actual.to_string().contains("sig"), "the foreign blob never reaches the wire");
    }

    /// The §8.5 knob: `include_reasoning_payloads == false` short-circuits the
    /// gate to "omit" — same wire as a vendor without echo support.
    #[test]
    fn knob_off_omits_payloads_and_reports_none() {
        let payload = OpaquePayload::OpenRouter {
            entries: vec![entry(0, "reasoning.text", "anthropic-claude-v1", "step")],
        };
        let provider = OpenAiProvider::openrouter("test-key".into(), None);
        let (actual, carried) = assistant_message(&provider, &payload, false);
        assert!(!carried);
        assert_eq!(actual[0]["content"], "let me think\nthe answer");
        assert!(actual[0].get("reasoning_details").is_none());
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
        let (wire, carried) = provider
            .convert_messages(&super::super::render::blocks_to_messages(&blocks), true);
        assert!(!carried, "no stored payload — nothing replayed");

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
