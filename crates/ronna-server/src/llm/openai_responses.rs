//! The OpenAI-branded provider, speaking the Responses API (`/v1/responses`).
//!
//! Decision (docs/reasoning-subsystem.md §4): the OpenAI provider speaks the
//! Responses API only — Chat Completions is obsolete *for the OpenAI provider*.
//! The generic chat-completions machinery lives on in `openai.rs` as the shared
//! OpenAI-compatible chat base (OpenRouter today, Mistral later). This module
//! keeps `type_id() == "openai"` (§4.1): the wire surface changed, the provider
//! identity — and every persisted provider instance bound to it — did not.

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

const DEFAULT_BASE_URL: &str = "https://api.openai.com/v1";

pub struct OpenAiResponsesProvider {
    client: Client,
    api_key: String,
    base_url: String,
}

impl OpenAiResponsesProvider {
    pub fn new(api_key: String, base_url: Option<String>) -> Self {
        Self {
            client: crate::http::streaming_client(),
            api_key,
            base_url: base_url.unwrap_or_else(|| DEFAULT_BASE_URL.to_string()),
        }
    }

    fn endpoint(&self) -> String {
        format!("{}/responses", self.base_url)
    }

    /// Build the Responses request body (§5.1). Policy, in one place:
    /// - `store: false` unconditionally — responses are never retained
    ///   server-side (§8.2: locally-owned state, ZDR, fork-safety), regardless
    ///   of model.
    /// - `reasoning: { summary: "auto", effort? }` and
    ///   `include: ["reasoning.encrypted_content"]` only for reasoning-capable
    ///   models (slug-map capability non-empty) — the API rejects the reasoning
    ///   object on non-reasoning models, which stay listed and selectable.
    ///   The arriving `encrypted_content` is captured onto
    ///   `ThinkingEnd { opaque }` (§8.4 item 3) for the stateless replay.
    ///
    /// `include_reasoning_payloads` is the §8.5 knob; the returned bool
    /// reports whether any stored payload was actually replayed.
    fn build_request_body(
        &self,
        request: &CompletionRequest,
        stream: bool,
        include_reasoning_payloads: bool,
    ) -> (ResponsesRequest, bool) {
        let (instructions, input, carried_payloads) =
            convert_input(&request.messages, include_reasoning_payloads);

        let tools: Vec<ResponsesTool> = request
            .tools
            .iter()
            .map(|t| ResponsesTool {
                r#type: "function",
                name: t.name.clone(),
                description: t.description.clone(),
                parameters: t.parameters.clone(),
            })
            .collect();

        let reasoning_capable = !openai_reasoning_for_slug(&request.model).is_empty();

        let body = ResponsesRequest {
            model: request.model.clone(),
            input,
            instructions,
            tools: if tools.is_empty() { None } else { Some(tools) },
            max_output_tokens: request.max_tokens,
            temperature: request.temperature,
            stream,
            store: false,
            reasoning: reasoning_capable.then(|| ReasoningParam {
                summary: "auto",
                effort: request.reasoning.and_then(openai_reasoning_effort),
            }),
            include: reasoning_capable.then(|| vec!["reasoning.encrypted_content"]),
        };
        (body, carried_payloads)
    }
}

/// Convert neutral messages into the Responses `instructions` string plus the
/// typed `input` items array (§5.1 mapping table). System content becomes the
/// top-level `instructions` — never an input item.
///
/// Reasoning echo (§8.1/§8.3): a reasoning part carrying the
/// `OpenAiResponses` payload — gated on that exact variant and the §8.5 knob
/// — replays as a `reasoning` input item preserving the server-assigned id,
/// the visible summary, the constant-null status, and the encrypted blob
/// verbatim, placed BEFORE the group's message/function_call items so the
/// reasoning precedes its required following item. Any other reasoning part
/// folds into the message text (§7 degradation — foreign variants are
/// omitted, never adapted).
fn convert_input(
    messages: &[Message],
    include_reasoning_payloads: bool,
) -> (Option<String>, Vec<InputItem>, bool) {
    let mut instructions: Vec<String> = Vec::new();
    let mut items: Vec<InputItem> = Vec::new();
    let mut carried_payloads = false;

    for msg in messages {
        let role = match msg.role {
            Role::System => {
                match &msg.content {
                    MessageContent::Text(text) => instructions.push(text.clone()),
                    MessageContent::Parts(parts) => {
                        for part in parts {
                            if let ContentPart::Text { text }
                            | ContentPart::Reasoning { text, .. } = part
                            {
                                instructions.push(text.clone());
                            }
                        }
                    }
                }
                continue;
            }
            Role::User => "user",
            Role::Assistant => "assistant",
        };

        match &msg.content {
            MessageContent::Text(text) => {
                items.push(InputItem::Message { role, content: text.clone() });
            }
            MessageContent::Parts(parts) => {
                // Emit each item at its ORIGINAL block position — a reasoning
                // item must be immediately followed by its own required item
                // (§8.1: "reasoning item provided without its required
                // following item"), so bucketing-then-concatenating by type
                // would corrupt a multi-pair turn like [Reasoning, Call,
                // Reasoning, Call]. Assistant text (plus any folded/degraded
                // reasoning, §7) buffers into one message flushed at its
                // position ahead of the next ordering item.
                let mut pending_text: Vec<String> = Vec::new();
                macro_rules! flush_text {
                    () => {
                        if !pending_text.is_empty() {
                            items.push(InputItem::Message {
                                role,
                                content: pending_text.join("\n"),
                            });
                            pending_text.clear();
                        }
                    };
                }

                for part in parts {
                    match part {
                        ContentPart::Text { text } => pending_text.push(text.clone()),
                        ContentPart::Reasoning { text, opaque } => match opaque {
                            Some(OpaquePayload::OpenAiResponses { item_id, encrypted_content })
                                if include_reasoning_payloads =>
                            {
                                flush_text!();
                                carried_payloads = true;
                                items.push(InputItem::Reasoning {
                                    id: item_id.clone(),
                                    summary: vec![ReasoningSummaryText {
                                        r#type: "summary_text",
                                        text: text.clone(),
                                    }],
                                    // Constant null per §5.3 — never stored.
                                    status: None,
                                    encrypted_content: encrypted_content.clone(),
                                });
                            }
                            // Absent, foreign-variant, or knob-suppressed
                            // payload: fold the text (§7), omit the blob.
                            _ => pending_text.push(text.clone()),
                        },
                        ContentPart::ToolUse { id, name, input } => {
                            flush_text!();
                            items.push(InputItem::FunctionCall {
                                call_id: id.clone(),
                                name: name.clone(),
                                arguments: serde_json::to_string(input).unwrap_or_default(),
                            });
                        }
                        // A tool error is a result whose output carries the
                        // error text — render_group already folds tool_error
                        // into ToolResult, mirroring every renderer.
                        ContentPart::ToolResult { tool_use_id, content } => {
                            flush_text!();
                            items.push(InputItem::FunctionCallOutput {
                                call_id: tool_use_id.clone(),
                                output: content.clone(),
                            });
                        }
                    }
                }

                flush_text!();
            }
        }
    }

    let instructions =
        if instructions.is_empty() { None } else { Some(instructions.join("\n\n")) };
    (instructions, items, carried_payloads)
}

impl LlmProvider for OpenAiResponsesProvider {
    async fn stream(&self, request: CompletionRequest) -> Result<EventStream, LlmError> {
        Ok(self.open_turn(request, true).await?.events)
    }
}

impl OpenAiResponsesProvider {
    /// Open one streaming turn. `include_reasoning_payloads` is the §8.5
    /// knob; the returned [`provider_module::OpenedTurn`] reports whether the
    /// built request actually carried replayed payloads.
    pub(super) async fn open_turn(
        &self,
        request: CompletionRequest,
        include_reasoning_payloads: bool,
    ) -> Result<provider_module::OpenedTurn, LlmError> {
        info!(
            model = %request.model,
            messages = request.messages.len(),
            "openai responses stream request"
        );
        debug!(body = ?serde_json::to_string(&request.messages), "request messages");

        let (body, carried_payloads) =
            self.build_request_body(&request, true, include_reasoning_payloads);
        let client = self.client.clone();
        let api_key = self.api_key.clone();
        let endpoint = self.endpoint();

        type Inner = EventStream;

        enum Phase {
            Init(Client, String, String, ResponsesRequest),
            Streaming(Inner),
        }

        let lazy = stream::unfold(
            Phase::Init(client, api_key, endpoint, body),
            |phase| async move {
                match phase {
                    Phase::Init(client, api_key, endpoint, body) => {
                        let result = client
                            .post(&endpoint)
                            .bearer_auth(&api_key)
                            .json(&body)
                            .send()
                            .await;

                        let response = match result {
                            Ok(r) => r,
                            Err(e) => {
                                warn!(error = %e, "openai responses stream failed");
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
                                        retry_after_secs: crate::http::retry_after(&response),
                                    }),
                                    Phase::Streaming(empty),
                                ));
                            }
                            let text = response.text().await.unwrap_or_default();
                            warn!(status, body = %text, "openai responses stream failed");
                            let empty: Inner = Box::pin(stream::empty());
                            return Some((
                                Err(LlmError::Api { status, message: text }),
                                Phase::Streaming(empty),
                            ));
                        }

                        info!("openai responses stream connected");

                        let state = ResponsesSseState::default();

                        let sse = response
                            .bytes_stream()
                            .eventsource()
                            .scan(state, |state, result| {
                                let events: Vec<Result<StreamEvent, LlmError>> = match result {
                                    Ok(event) => parse_responses_event(&event.data, state),
                                    Err(e) => {
                                        warn!("SSE stream error: {e}");
                                        vec![Err(LlmError::Stream(e.to_string()))]
                                    }
                                };
                                futures::future::ready(Some(events))
                            })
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

// --- SSE parsing (§5.2 / §5.4) ---

/// Cross-event SSE decoding state threaded through the stream `scan`.
///
/// The Responses API supports parallel function calls, and whether item
/// lifecycles interleave on the wire is `[uncertain]` — ingestion's trackers
/// are single-slot, so this parser SERIALIZES per-item lifecycles: tool-call
/// lifecycles are buffered per item and emitted as contiguous
/// `Start → InputDelta → End` runs after `MessageEnd` (the chat-base
/// `tool_buffer` precedent); reasoning items stream live while a single item
/// is open and defer otherwise, each item's `ThinkingDelta… → ThinkingEnd`
/// emitted as a contiguous run.
#[derive(Default)]
struct ResponsesSseState {
    /// function_call items in flight, keyed by item id (`fc_…`), arrival order.
    calls: Vec<CallInFlight>,
    /// Fully-serialized tool lifecycles, drained after `MessageEnd`.
    tool_events: Vec<StreamEvent>,
    /// True once any function_call item completed → `StopReason::ToolUse`.
    saw_function_call: bool,
    /// The reasoning item currently streaming live reasoning deltas.
    open_reasoning: Option<String>,
    /// Reasoning deltas that arrived for an item other than the open one,
    /// buffered per item id until they can emit as a contiguous run.
    deferred_reasoning: Vec<DeferredReasoning>,
    /// Last `summary_index` seen per reasoning item id. Successive summary
    /// parts stream with NO separator on the wire — the section boundary is
    /// only visible as an index bump, so the joiner prefixes a blank line
    /// there (whole-line bold section titles stay whole-line downstream).
    summary_positions: Vec<(String, u64)>,
}

struct CallInFlight {
    item_id: String,
    call_id: String,
    name: String,
    /// Arguments accumulated from `function_call_arguments.delta` events.
    accumulated: String,
    /// The full arguments string from `function_call_arguments.done`, held as
    /// an integrity check against the accumulated deltas (ContentFinal
    /// pattern) until the item's `output_item.done` closes the lifecycle.
    final_args: Option<String>,
}

struct DeferredReasoning {
    item_id: String,
    /// Buffered delta events, each already carrying its channel —
    /// `ThinkingDelta` (verbatim) or `ThinkingSummaryDelta` (display-only) —
    /// so deferral never conflates the two.
    deltas: Vec<StreamEvent>,
    /// The item's `output_item.done` arrived while another item was open; the
    /// full run is flushed once the open slot frees.
    done: bool,
    /// The continuity payload captured from the item's `output_item.done`
    /// (§8.4 item 3), attached to the buffered run's ThinkingEnd on flush.
    opaque: Option<OpaquePayload>,
}

/// `response.status` is a six-value enum `[proven]`; the terminal handler
/// matches it exhaustively so a new status can't be silently mis-mapped.
enum ResponseStatus {
    Completed,
    Failed,
    InProgress,
    Cancelled,
    Queued,
    Incomplete,
}

impl ResponseStatus {
    fn parse(status: &str) -> Option<Self> {
        Some(match status {
            "completed" => Self::Completed,
            "failed" => Self::Failed,
            "in_progress" => Self::InProgress,
            "cancelled" => Self::Cancelled,
            "queued" => Self::Queued,
            "incomplete" => Self::Incomplete,
            _ => return None,
        })
    }
}

fn parse_responses_event(
    data: &str,
    state: &mut ResponsesSseState,
) -> Vec<Result<StreamEvent, LlmError>> {
    let value: Value = match serde_json::from_str(data) {
        Ok(v) => v,
        Err(_) => return vec![],
    };

    match value["type"].as_str().unwrap_or_default() {
        "response.output_text.delta" => match value["delta"].as_str() {
            Some(text) if !text.is_empty() => {
                vec![Ok(StreamEvent::TextDelta { text: text.to_string() })]
            }
            _ => vec![],
        },

        // The two reasoning delta families are DISTINCT channels (§5.2):
        // summary_text (o-series/gpt-5) is the lossy display-only summary,
        // reasoning_text (gpt-oss) is verbatim reasoning. Conflating them put
        // summaries into block content — un-conflated here for good.
        "response.reasoning_summary_text.delta" => {
            let item_id = value["item_id"].as_str().unwrap_or_default();
            match value["delta"].as_str() {
                Some(text) if !text.is_empty() => {
                    let text = joined_summary_delta(
                        state,
                        item_id,
                        value["summary_index"].as_u64(),
                        text,
                    );
                    reasoning_delta(state, item_id, StreamEvent::ThinkingSummaryDelta { text })
                }
                _ => vec![],
            }
        }
        "response.reasoning_text.delta" => {
            let item_id = value["item_id"].as_str().unwrap_or_default();
            match value["delta"].as_str() {
                Some(text) if !text.is_empty() => reasoning_delta(
                    state,
                    item_id,
                    StreamEvent::ThinkingDelta { text: text.to_string() },
                ),
                _ => vec![],
            }
        }

        "response.output_item.added" => {
            let item = &value["item"];
            if item["type"].as_str() == Some("function_call") {
                // `call_id` (`call_…`) is the canonical id the later
                // function_call_output must reference; `id` (`fc_…`) keys the
                // argument-delta correlation [proven].
                state.calls.push(CallInFlight {
                    item_id: item["id"].as_str().unwrap_or_default().to_string(),
                    call_id: item["call_id"].as_str().unwrap_or_default().to_string(),
                    name: item["name"].as_str().unwrap_or_default().to_string(),
                    accumulated: item["arguments"].as_str().unwrap_or_default().to_string(),
                    final_args: None,
                });
            }
            // A reasoning item's `added` does NOT emit ThinkingStart — thinking
            // blocks are created lazily on the first ThinkingDelta (§5.2).
            vec![]
        }

        "response.function_call_arguments.delta" => {
            let item_id = value["item_id"].as_str().unwrap_or_default();
            match state.calls.iter_mut().find(|c| c.item_id == item_id) {
                Some(call) => {
                    if let Some(delta) = value["delta"].as_str() {
                        call.accumulated.push_str(delta);
                    }
                }
                None => warn!(item_id, "argument delta for unknown function_call item"),
            }
            vec![]
        }

        "response.function_call_arguments.done" => {
            let item_id = value["item_id"].as_str().unwrap_or_default();
            if let Some(call) = state.calls.iter_mut().find(|c| c.item_id == item_id) {
                call.final_args = value["arguments"].as_str().map(str::to_string);
            }
            vec![]
        }

        "response.output_item.done" => {
            let item = &value["item"];
            match item["type"].as_str() {
                Some("function_call") => {
                    finalize_function_call(state, item);
                    vec![]
                }
                // The reasoning item's `done` is the only event carrying the
                // completed item's `encrypted_content` + id (§5.2) — the
                // ThinkingEnd { opaque } capture point (§8.4 item 3).
                Some("reasoning") => reasoning_done(state, item),
                _ => vec![],
            }
        }

        "response.completed" | "response.incomplete" | "response.failed" => {
            terminal_event(&value, state)
        }

        // Everything else — response.created / response.in_progress, item
        // part/done bookkeeping (`output_text.done`,
        // `reasoning_summary_part.*`, `content_part.*`, …) — carries no
        // information the neutral events need.
        _ => vec![],
    }
}

/// The function_call item's `output_item.done` is the authoritative lifecycle
/// close (§5.2): emit the contiguous `Start → InputDelta → End` run into the
/// tool buffer, with the item's full `arguments` as the integrity-checked
/// payload (the accumulated deltas are the cross-check, ContentFinal pattern).
fn finalize_function_call(state: &mut ResponsesSseState, item: &Value) {
    let item_id = item["id"].as_str().unwrap_or_default();
    let call = match state.calls.iter().position(|c| c.item_id == item_id) {
        Some(idx) => state.calls.remove(idx),
        None => {
            // No `added` seen — build the lifecycle from the done item alone.
            warn!(item_id, "function_call done without added — using done item fields");
            CallInFlight {
                item_id: item_id.to_string(),
                call_id: item["call_id"].as_str().unwrap_or_default().to_string(),
                name: item["name"].as_str().unwrap_or_default().to_string(),
                accumulated: String::new(),
                final_args: None,
            }
        }
    };

    let authoritative = item["arguments"]
        .as_str()
        .map(str::to_string)
        .or(call.final_args)
        .unwrap_or_else(|| call.accumulated.clone());
    if !call.accumulated.is_empty() && call.accumulated != authoritative {
        warn!(
            item_id,
            "accumulated argument deltas disagree with final arguments — using final"
        );
    }

    state.tool_events.push(StreamEvent::ToolUseStart {
        id: call.call_id,
        name: call.name,
    });
    if !authoritative.is_empty() {
        state.tool_events.push(StreamEvent::ToolUseInputDelta { json: authoritative });
    }
    state.tool_events.push(StreamEvent::ToolUseEnd);
    state.saw_function_call = true;
}

/// Join successive summary parts of one reasoning item: the first delta of a
/// new part (a `summary_index` the item hasn't streamed yet) gets a blank
/// line prefixed, since the wire concatenates parts with no separator — which
/// otherwise glues a following bold section header onto the prior part's last
/// line. This is the authoritative fix, driven by the wire's `summary_index`
/// metadata; `ThinkingBlock.vue`'s `fixedSummary` regex is a display-side
/// belt-and-suspenders that re-inserts the same break for pre-v15 rows (stored
/// before this joiner existed) and any header glued mid-part.
fn joined_summary_delta(
    state: &mut ResponsesSseState,
    item_id: &str,
    summary_index: Option<u64>,
    text: &str,
) -> String {
    let index = summary_index.unwrap_or(0);
    match state.summary_positions.iter_mut().find(|(id, _)| id == item_id) {
        Some((_, last)) => {
            let part_boundary = *last != index;
            *last = index;
            if part_boundary { format!("\n\n{text}") } else { text.to_string() }
        }
        None => {
            state.summary_positions.push((item_id.to_string(), index));
            text.to_string()
        }
    }
}

/// Route a reasoning delta event (verbatim or summary — the channel is baked
/// into the event): stream live while its item holds the single open slot;
/// defer deltas for any other item so each item's run stays contiguous for
/// ingestion's single-slot thinking tracker.
fn reasoning_delta(
    state: &mut ResponsesSseState,
    item_id: &str,
    event: StreamEvent,
) -> Vec<Result<StreamEvent, LlmError>> {
    match state.open_reasoning.as_deref() {
        Some(open) if open == item_id => vec![Ok(event)],
        Some(_) => {
            defer_reasoning(state, item_id, event);
            vec![]
        }
        None => {
            // A delta that races in after its own item's `output_item.done`
            // (§5.2/O-3): the item is already recorded closed (deferred, done).
            // Append to its buffered run so it stays one contiguous block rather
            // than reopening the slot and splitting off a spurious new block.
            if state.deferred_reasoning.iter().any(|d| d.item_id == item_id && d.done) {
                defer_reasoning(state, item_id, event);
                return vec![];
            }
            // A fresh item — or one deferred while another held the slot but not
            // yet closed — takes the open slot and pulls its buffered deltas.
            state.open_reasoning = Some(item_id.to_string());
            let mut events: Vec<Result<StreamEvent, LlmError>> =
                take_deferred(state, item_id).into_iter().map(Ok).collect();
            events.push(Ok(event));
            events
        }
    }
}

fn defer_reasoning(state: &mut ResponsesSseState, item_id: &str, event: StreamEvent) {
    match state.deferred_reasoning.iter_mut().find(|d| d.item_id == item_id) {
        Some(entry) => entry.deltas.push(event),
        None => state.deferred_reasoning.push(DeferredReasoning {
            item_id: item_id.to_string(),
            deltas: vec![event],
            done: false,
            opaque: None,
        }),
    }
}

fn take_deferred(state: &mut ResponsesSseState, item_id: &str) -> Vec<StreamEvent> {
    match state.deferred_reasoning.iter().position(|d| d.item_id == item_id) {
        Some(idx) => state.deferred_reasoning.remove(idx).deltas,
        None => vec![],
    }
}

/// The reasoning item's `output_item.done` triggers `ThinkingEnd` (§5.2) and
/// is the capture point for the item's continuity payload: the
/// server-assigned id plus `encrypted_content`, when present (§8.4 item 3).
/// If the item holds the open slot, close it and flush any deferred items
/// whose lifecycles completed in the meantime. Otherwise mark it closed in
/// the deferred buffer so its run flushes contiguously later — this also lets
/// a delta that races in after its own `done` (§5.2/O-3) still append to the
/// item instead of reopening a spurious new block.
fn reasoning_done(
    state: &mut ResponsesSseState,
    item: &Value,
) -> Vec<Result<StreamEvent, LlmError>> {
    let item_id = item["id"].as_str().unwrap_or_default();
    let opaque = item["encrypted_content"].as_str().map(|encrypted_content| {
        OpaquePayload::OpenAiResponses {
            item_id: item_id.to_string(),
            encrypted_content: encrypted_content.to_string(),
        }
    });

    match state.open_reasoning.as_deref() {
        Some(open) if open == item_id => {
            state.open_reasoning = None;
            let mut events = vec![Ok(StreamEvent::ThinkingEnd { opaque })];
            events.extend(flush_completed_deferred(state));
            events
        }
        // The item isn't the one holding the open slot (another item is open,
        // or none is). Record it closed in the deferred buffer — creating the
        // entry if its deltas haven't arrived, or ever race in late (§5.2/O-3) —
        // rather than flushing now. Its buffered run emits as a contiguous
        // `ThinkingDelta… → ThinkingEnd` when the open slot next drains completed
        // items (`flush_completed_deferred`) or at the terminal
        // (`flush_all_reasoning`). Deferring the unit `ThinkingEnd` for a
        // summary-less item to the terminal is harmless: ingestion no-ops on a
        // `ThinkingEnd` with no open thinking block.
        _ => {
            match state.deferred_reasoning.iter_mut().find(|d| d.item_id == item_id) {
                Some(entry) => {
                    entry.done = true;
                    entry.opaque = opaque;
                }
                None => state.deferred_reasoning.push(DeferredReasoning {
                    item_id: item_id.to_string(),
                    deltas: vec![],
                    done: true,
                    opaque,
                }),
            }
            vec![]
        }
    }
}

/// Drain deferred reasoning items whose `output_item.done` already arrived,
/// each as a contiguous `ThinkingDelta… → ThinkingEnd` run carrying its
/// captured payload.
fn flush_completed_deferred(state: &mut ResponsesSseState) -> Vec<Result<StreamEvent, LlmError>> {
    let mut events = vec![];
    while let Some(idx) = state.deferred_reasoning.iter().position(|d| d.done) {
        let entry = state.deferred_reasoning.remove(idx);
        events.extend(entry.deltas.into_iter().map(Ok));
        events.push(Ok(StreamEvent::ThinkingEnd { opaque: entry.opaque }));
    }
    events
}

/// Close whatever reasoning is still in flight before the terminal event:
/// the open item ends (no `done` was seen, so it has no payload), and every
/// deferred item flushes as a contiguous run with whatever payload its `done`
/// captured — no streamed reasoning is lost.
fn flush_all_reasoning(state: &mut ResponsesSseState) -> Vec<Result<StreamEvent, LlmError>> {
    let mut events = vec![];
    if state.open_reasoning.take().is_some() {
        events.push(Ok(StreamEvent::ThinkingEnd { opaque: None }));
    }
    for entry in state.deferred_reasoning.drain(..) {
        events.extend(entry.deltas.into_iter().map(Ok));
        events.push(Ok(StreamEvent::ThinkingEnd { opaque: entry.opaque }));
    }
    events
}

/// Handle the three terminal SSE events (§5.4). All share the envelope
/// `{ type, sequence_number, response }`; the response's `status` is matched
/// exhaustively across all six values.
fn terminal_event(
    value: &Value,
    state: &mut ResponsesSseState,
) -> Vec<Result<StreamEvent, LlmError>> {
    let response = &value["response"];
    let raw_status = response["status"].as_str().unwrap_or_default();
    let Some(status) = ResponseStatus::parse(raw_status) else {
        warn!(status = raw_status, "terminal event with unknown response.status");
        return vec![];
    };

    match status {
        ResponseStatus::Completed => {
            let stop_reason = if state.saw_function_call {
                StopReason::ToolUse
            } else {
                StopReason::EndTurn
            };
            finish(state, response, stop_reason)
        }
        ResponseStatus::Incomplete => {
            let stop_reason = match response["incomplete_details"]["reason"].as_str() {
                Some("max_output_tokens") => StopReason::MaxTokens,
                Some("content_filter") => StopReason::ContentFilter,
                other => {
                    warn!(reason = ?other, "incomplete response with unknown reason");
                    StopReason::EndTurn
                }
            };
            finish(state, response, stop_reason)
        }
        ResponseStatus::Failed => {
            // A server verdict on an in-band 200 stream — terminal per
            // `is_recoverable` (no transport reconnect).
            let code = response["error"]["code"].as_str().unwrap_or("unknown");
            let message = response["error"]["message"].as_str().unwrap_or("response failed");
            vec![Err(LlmError::Api {
                status: 200,
                message: format!("{code}: {message}"),
            })]
        }
        ResponseStatus::Cancelled => vec![Err(LlmError::Api {
            status: 200,
            message: "response cancelled by server".into(),
        })],
        // Non-terminal statuses on a terminal-named event are a protocol
        // violation — ignore rather than fabricate an end-of-turn.
        ResponseStatus::InProgress | ResponseStatus::Queued => {
            warn!(status = raw_status, "terminal event carrying non-terminal status — ignored");
            vec![]
        }
    }
}

/// Emit the end-of-turn sequence: close any in-flight reasoning, then
/// `MessageEnd`, then the buffered per-item tool lifecycles (chat-base
/// ordering — ingestion resets its trackers at MessageEnd, so complete
/// lifecycles follow it).
fn finish(
    state: &mut ResponsesSseState,
    response: &Value,
    stop_reason: StopReason,
) -> Vec<Result<StreamEvent, LlmError>> {
    let mut events = flush_all_reasoning(state);
    events.push(Ok(StreamEvent::MessageEnd {
        usage: parse_usage(response),
        stop_reason,
    }));
    events.extend(state.tool_events.drain(..).map(Ok));
    events
}

/// Usage from the terminal `response.usage` (§5.4). Defensive: `usage` is
/// null on `failed` and may be absent or partial on `incomplete`;
/// `reasoning_tokens` is present only when reasoning occurred — absent means
/// `None`, never a fabricated zero. `input_tokens_details.cached_tokens` is
/// deliberately not tracked (a cost datum, not a reasoning datum).
fn parse_usage(response: &Value) -> Usage {
    let usage = &response["usage"];
    Usage {
        input_tokens: usage["input_tokens"].as_u64().unwrap_or(0) as u32,
        output_tokens: usage["output_tokens"].as_u64().unwrap_or(0) as u32,
        reasoning_tokens: usage["output_tokens_details"]["reasoning_tokens"]
            .as_u64()
            .map(|v| v as u32),
    }
}

// --- Wire types for Responses API serialization (§5.1) ---

#[derive(Serialize)]
struct ResponsesRequest {
    model: String,
    input: Vec<InputItem>,
    #[serde(skip_serializing_if = "Option::is_none")]
    instructions: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<Vec<ResponsesTool>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_output_tokens: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f32>,
    stream: bool,
    /// Always `false` — see `build_request_body`.
    store: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning: Option<ReasoningParam>,
    #[serde(skip_serializing_if = "Option::is_none")]
    include: Option<Vec<&'static str>>,
}

#[derive(Serialize)]
struct ReasoningParam {
    /// Opt-in for visible reasoning summaries — without it, no reasoning text
    /// ever streams (§5.1).
    summary: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    effort: Option<String>,
}

/// One Responses `input` item. `call_id` (not Chat's `tool_call_id`) links a
/// function_call to its function_call_output `[proven]`.
#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum InputItem {
    Message { role: &'static str, content: String },
    FunctionCall { call_id: String, name: String, arguments: String },
    FunctionCallOutput { call_id: String, output: String },
    /// The replayed reasoning item (§5.3/§8.3): the server-assigned id, the
    /// visible summary, the constant-null `status` (hardcoded, never stored),
    /// and the encrypted continuity blob — all verbatim, per the
    /// replay-all-items-since-last-user-message requirement (§8.1).
    Reasoning {
        id: String,
        summary: Vec<ReasoningSummaryText>,
        status: Option<String>,
        encrypted_content: String,
    },
}

/// One `summary` entry of a replayed reasoning item (§5.3).
#[derive(Serialize)]
struct ReasoningSummaryText {
    r#type: &'static str,
    text: String,
}

/// Responses function tools are flat — no Chat-style `function` nesting.
#[derive(Serialize)]
struct ResponsesTool {
    r#type: &'static str,
    name: String,
    description: String,
    parameters: Value,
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

// --- Reasoning level knowledge (OpenAI-branded, §5.5) ---

/// Translate a selected level into OpenAI's reasoning effort value — sent
/// nested as `reasoning.effort` on the Responses API (§5.1). Off/Auto/Max
/// have no effort representation (and are never advertised for OpenAI), so
/// they map to None — deferring to the model default rather than sending an
/// invalid value.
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
/// from a base-slug map of the documented effort enum
/// (`minimal/low/medium/high/xhigh`). The slug is normalized first: a trailing
/// dated snapshot suffix (`-2026-04-23`) is stripped so dated pins share their
/// base entry, while identity suffixes (`-pro`/`-mini`/`-nano`/`-codex`) stay.
/// The map is also the request-policy capability gate: an empty capability
/// means no `reasoning` object and no `include` on the request (§5.1).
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

// --- Provider module ---

fn provider_from_config(config: &Value) -> Result<OpenAiResponsesProvider, LlmError> {
    let api_key = config["api_key"]
        .as_str()
        .ok_or_else(|| LlmError::MissingKey("openai".into()))?
        .to_string();
    let base_url = config["base_url"].as_str().map(String::from);
    Ok(OpenAiResponsesProvider::new(api_key, base_url))
}

pub struct OpenAiModule {
    store: super::http_store::HttpProviderStore,
}

impl OpenAiModule {
    pub async fn new(tx: crate::store::StoreTx) -> Self {
        // Same domain + table as the pre-Responses module: existing provider
        // instances keep working untouched (§4.1 type_id continuity).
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

        tokio::spawn(provider_module::run_http_bind_loop_with_replay(
            req_rx,
            resp_tx,
            move |blocks, selector, tools, reasoning, include_reasoning_payloads| {
                let model = match selector {
                    super::types::ModelSelector::Specific(m) => m,
                    // TODO: get the correct model dynamically
                    super::types::ModelSelector::Lightweight => "gpt-5-nano".into(),
                };
                let provider = OpenAiResponsesProvider::new(api_key.clone(), base_url.clone());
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
            let provider = provider_from_config(&ctx.config)?;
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
            let provider = provider_from_config(&config)?;
            let url = format!("{}/models", provider.base_url);
            info!(url, "fetching model list");

            let response = provider
                .client
                .get(&url)
                .bearer_auth(&provider.api_key)
                .send()
                .await?;

            if !response.status().is_success() {
                let status = response.status().as_u16();
                if status == 429 {
                    return Err(LlmError::RateLimited {
                        retry_after_secs: crate::http::retry_after(&response),
                    });
                }
                let text = response.text().await.unwrap_or_default();
                warn!(status, body = %text, "list_models failed");
                return Err(LlmError::Api { status, message: text });
            }

            let wire: WireModelsResponse = response.json().await?;
            let vendor = if provider.base_url == DEFAULT_BASE_URL {
                "OpenAI"
            } else {
                "OpenAI (custom)"
            };
            let mut models: Vec<ModelInfo> = wire
                .data
                .into_iter()
                .map(|m| ModelInfo {
                    reasoning: openai_reasoning_for_slug(&m.id),
                    name: m.name.unwrap_or_else(|| m.id.clone()),
                    id: m.id,
                    vendor: vendor.to_string(),
                })
                .collect();
            models.sort_by(|a, b| a.name.cmp(&b.name));
            info!(count = models.len(), "fetched models");
            Ok(models)
        })
    }
}

// --- Tests ---

/// Request-builder goldens (§10.2): the §5.1 block→item mapping and request
/// policy, pinned as exact body JSON.
#[cfg(test)]
mod request_builder_goldens {
    use super::*;
    use crate::chat::{Block, Role as ChatRole};

    fn block(id: i64, role: Option<ChatRole>, ty: &str, fields: &[(&str, &str)]) -> Block {
        let mut m = serde_json::Map::new();
        for (k, v) in fields {
            m.insert((*k).into(), Value::String((*v).into()));
        }
        Block { id, role, block_type: ty.into(), created_at: String::new(), fields: m }
    }

    fn thinking_text_tool_blocks() -> Vec<Block> {
        vec![
            block(1, Some(ChatRole::System), "system_prompt", &[("content", "be helpful")]),
            block(2, Some(ChatRole::User), "text", &[("content", "what is x?")]),
            block(3, Some(ChatRole::Assistant), "thinking", &[("content", "let me think")]),
            block(4, Some(ChatRole::Assistant), "text", &[("content", "the answer")]),
            block(5, Some(ChatRole::Assistant), "tool_call", &[
                ("tool_call_id", "call_1"),
                ("name", "search"),
                ("input", "{\"q\":\"x\"}"),
            ]),
            block(6, Some(ChatRole::Assistant), "tool_result", &[
                ("tool_call_id", "call_1"),
                ("content", "result data"),
            ]),
        ]
    }

    fn body_for(model: &str, reasoning: Option<ReasoningLevel>) -> Value {
        let provider = OpenAiResponsesProvider::new("test-key".into(), None);
        let request = CompletionRequest {
            model: model.into(),
            messages: super::super::render::blocks_to_messages(&thinking_text_tool_blocks()),
            tools: vec![ToolDefinition {
                name: "search".into(),
                description: "Search the web".into(),
                parameters: serde_json::json!({ "type": "object" }),
            }],
            max_tokens: None,
            temperature: None,
            stream: true,
            reasoning,
        };
        serde_json::to_value(provider.build_request_body(&request, true, true).0)
            .expect("body serializes")
    }

    /// A thinking + text + tool turn against a reasoning-capable model: system
    /// content lands in `instructions` (never an input item), items appear in
    /// order with `call_id` naming, `store` is false, and the capability gate
    /// admits the `reasoning` object + encrypted-content include.
    #[test]
    fn reasoning_capable_model_builds_exact_body() {
        let expected = serde_json::json!({
            "model": "gpt-5",
            "input": [
                { "type": "message", "role": "user", "content": "what is x?" },
                { "type": "message", "role": "assistant", "content": "let me think\nthe answer" },
                { "type": "function_call", "call_id": "call_1", "name": "search", "arguments": "{\"q\":\"x\"}" },
                { "type": "function_call_output", "call_id": "call_1", "output": "result data" }
            ],
            "instructions": "be helpful",
            "tools": [
                { "type": "function", "name": "search", "description": "Search the web", "parameters": { "type": "object" } }
            ],
            "stream": true,
            "store": false,
            "reasoning": { "summary": "auto", "effort": "high" },
            "include": ["reasoning.encrypted_content"]
        });
        assert_eq!(body_for("gpt-5", Some(ReasoningLevel::High)), expected);
    }

    /// A non-reasoning slug: NO `reasoning` object, NO `include` — but
    /// `store: false` is unconditional (§5.1 request policy).
    #[test]
    fn non_reasoning_model_omits_reasoning_but_keeps_store_false() {
        let expected = serde_json::json!({
            "model": "gpt-4o",
            "input": [
                { "type": "message", "role": "user", "content": "what is x?" },
                { "type": "message", "role": "assistant", "content": "let me think\nthe answer" },
                { "type": "function_call", "call_id": "call_1", "name": "search", "arguments": "{\"q\":\"x\"}" },
                { "type": "function_call_output", "call_id": "call_1", "output": "result data" }
            ],
            "instructions": "be helpful",
            "tools": [
                { "type": "function", "name": "search", "description": "Search the web", "parameters": { "type": "object" } }
            ],
            "stream": true,
            "store": false
        });
        assert_eq!(body_for("gpt-4o", Some(ReasoningLevel::High)), expected);
    }

    /// A capable model with no selected level still opts into summaries —
    /// without `summary: "auto"` no reasoning text ever streams (§5.1).
    #[test]
    fn capable_model_without_level_sends_summary_only() {
        let body = body_for("o3", None);
        assert_eq!(body["reasoning"], serde_json::json!({ "summary": "auto" }));
        assert_eq!(body["include"], serde_json::json!(["reasoning.encrypted_content"]));
    }

    /// Dated snapshot pins resolve to their base family for the capability
    /// gate (slug normalization).
    #[test]
    fn dated_snapshot_slug_stays_reasoning_capable() {
        let body = body_for("gpt-5-2026-04-23", Some(ReasoningLevel::Low));
        assert_eq!(
            body["reasoning"],
            serde_json::json!({ "summary": "auto", "effort": "low" })
        );
    }
}

/// Parser fixtures (§10.2): SSE event-line sequences → exact StreamEvent
/// sequences, pinning the §5.2/§5.4 mappings.
#[cfg(test)]
mod parser_fixtures {
    use super::*;
    use serde_json::json;

    fn parse(state: &mut ResponsesSseState, event: Value) -> Vec<Result<StreamEvent, LlmError>> {
        parse_responses_event(&event.to_string(), state)
    }

    fn parse_ok(state: &mut ResponsesSseState, event: Value) -> Vec<StreamEvent> {
        parse(state, event)
            .into_iter()
            .map(|r| r.expect("event parses cleanly"))
            .collect()
    }

    fn drive(events: Vec<Value>) -> Vec<Result<StreamEvent, LlmError>> {
        let mut state = ResponsesSseState::default();
        events
            .into_iter()
            .flat_map(|e| parse(&mut state, e))
            .collect()
    }

    fn completed(usage: Value) -> Value {
        json!({ "type": "response.completed", "response": { "status": "completed", "usage": usage } })
    }

    /// A plain text turn ending in `response.completed`: text deltas map to
    /// TextDelta, and the terminal usage — including
    /// `output_tokens_details.reasoning_tokens` — lands on MessageEnd with
    /// EndTurn.
    #[test]
    fn completed_text_turn_maps_usage_and_end_turn() {
        let out = drive(vec![
            json!({ "type": "response.created", "response": { "status": "in_progress" } }),
            json!({ "type": "response.output_item.added", "item": { "type": "message", "id": "msg_1" } }),
            json!({ "type": "response.output_text.delta", "item_id": "msg_1", "delta": "Hello" }),
            json!({ "type": "response.output_text.delta", "item_id": "msg_1", "delta": " world" }),
            json!({ "type": "response.output_text.done", "item_id": "msg_1", "text": "Hello world" }),
            completed(json!({
                "input_tokens": 12,
                "output_tokens": 40,
                "output_tokens_details": { "reasoning_tokens": 25 },
                "total_tokens": 52
            })),
        ]);
        let out: Vec<StreamEvent> = out.into_iter().map(|r| r.unwrap()).collect();

        assert!(matches!(&out[0], StreamEvent::TextDelta { text } if text == "Hello"));
        assert!(matches!(&out[1], StreamEvent::TextDelta { text } if text == " world"));
        match &out[2] {
            StreamEvent::MessageEnd { usage, stop_reason } => {
                assert_eq!(*stop_reason, StopReason::EndTurn);
                assert_eq!(usage.input_tokens, 12);
                assert_eq!(usage.output_tokens, 40);
                assert_eq!(usage.reasoning_tokens, Some(25));
            }
            other => panic!("expected MessageEnd, got {other:?}"),
        }
        assert_eq!(out.len(), 3);
    }

    /// `response.incomplete` with reason `max_output_tokens` → MaxTokens, with
    /// whatever usage the terminal carries read defensively (absent
    /// reasoning_tokens is None, never zero).
    #[test]
    fn incomplete_max_output_tokens_maps_to_max_tokens() {
        let out = drive(vec![
            json!({ "type": "response.output_text.delta", "item_id": "msg_1", "delta": "truncat" }),
            json!({ "type": "response.incomplete", "response": {
                "status": "incomplete",
                "incomplete_details": { "reason": "max_output_tokens" },
                "usage": { "input_tokens": 9, "output_tokens": 100 }
            } }),
        ]);
        let out: Vec<StreamEvent> = out.into_iter().map(|r| r.unwrap()).collect();
        match &out[1] {
            StreamEvent::MessageEnd { usage, stop_reason } => {
                assert_eq!(*stop_reason, StopReason::MaxTokens);
                assert_eq!(usage.input_tokens, 9);
                assert_eq!(usage.output_tokens, 100);
                assert_eq!(usage.reasoning_tokens, None);
            }
            other => panic!("expected MessageEnd, got {other:?}"),
        }
    }

    /// `response.incomplete` with reason `content_filter` → the new
    /// StopReason::ContentFilter, usage absent entirely (defensive read).
    #[test]
    fn incomplete_content_filter_maps_to_content_filter() {
        let out = drive(vec![json!({ "type": "response.incomplete", "response": {
            "status": "incomplete",
            "incomplete_details": { "reason": "content_filter" }
        } })]);
        let out: Vec<StreamEvent> = out.into_iter().map(|r| r.unwrap()).collect();
        match &out[0] {
            StreamEvent::MessageEnd { usage, stop_reason } => {
                assert_eq!(*stop_reason, StopReason::ContentFilter);
                assert_eq!(usage.reasoning_tokens, None);
            }
            other => panic!("expected MessageEnd, got {other:?}"),
        }
    }

    /// `response.failed` → a terminal `LlmError::Api` built from
    /// `response.error.{code,message}` — non-recoverable, no reconnect.
    #[test]
    fn failed_maps_to_terminal_api_error() {
        let mut state = ResponsesSseState::default();
        let out = parse(
            &mut state,
            json!({ "type": "response.failed", "response": {
                "status": "failed",
                "error": { "code": "server_error", "message": "The model failed to respond" },
                "usage": null
            } }),
        );
        assert_eq!(out.len(), 1);
        match &out[0] {
            Err(e @ LlmError::Api { message, .. }) => {
                assert!(message.contains("server_error"));
                assert!(message.contains("The model failed to respond"));
                assert!(!e.is_recoverable(), "response.failed is a server verdict — terminal");
            }
            other => panic!("expected terminal Api error, got {other:?}"),
        }
    }

    /// A function_call turn: ToolUseStart is keyed by `call_id` (not the
    /// `fc_…` item id), the lifecycle closes on the item's `output_item.done`
    /// with the authoritative full arguments, and the contiguous run is
    /// emitted after MessageEnd carrying StopReason::ToolUse.
    #[test]
    fn function_call_turn_serializes_lifecycle_after_message_end() {
        let out = drive(vec![
            json!({ "type": "response.output_item.added", "item": {
                "type": "function_call", "id": "fc_1", "call_id": "call_1",
                "name": "get_weather", "arguments": ""
            } }),
            json!({ "type": "response.function_call_arguments.delta", "item_id": "fc_1", "delta": "{\"city\":" }),
            json!({ "type": "response.function_call_arguments.delta", "item_id": "fc_1", "delta": "\"SF\"}" }),
            json!({ "type": "response.function_call_arguments.done", "item_id": "fc_1", "name": "get_weather", "arguments": "{\"city\":\"SF\"}" }),
            json!({ "type": "response.output_item.done", "item": {
                "type": "function_call", "id": "fc_1", "call_id": "call_1",
                "name": "get_weather", "arguments": "{\"city\":\"SF\"}"
            } }),
            completed(json!({ "input_tokens": 5, "output_tokens": 9 })),
        ]);
        let out: Vec<StreamEvent> = out.into_iter().map(|r| r.unwrap()).collect();

        assert!(
            matches!(&out[0], StreamEvent::MessageEnd { stop_reason: StopReason::ToolUse, .. }),
            "MessageEnd(ToolUse) precedes the buffered tool lifecycle"
        );
        assert!(matches!(&out[1], StreamEvent::ToolUseStart { id, name } if id == "call_1" && name == "get_weather"));
        assert!(matches!(&out[2], StreamEvent::ToolUseInputDelta { json } if json == "{\"city\":\"SF\"}"));
        assert!(matches!(&out[3], StreamEvent::ToolUseEnd));
        assert_eq!(out.len(), 4);
    }

    /// A reasoning-item turn: summary deltas stream live as the display-only
    /// ThinkingSummaryDelta (never ThinkingDelta — the lossy summary must not
    /// enter block content); the item's `output_item.done` — correlated by
    /// item id — emits the ThinkingEnd CARRYING the item's
    /// `encrypted_content` + id as the continuity payload (§8.4 item 3).
    /// No ThinkingStart is ever emitted.
    #[test]
    fn reasoning_item_turn_correlates_deltas_with_item_done() {
        let out = drive(vec![
            json!({ "type": "response.output_item.added", "item": { "type": "reasoning", "id": "rs_1" } }),
            json!({ "type": "response.reasoning_summary_text.delta", "item_id": "rs_1", "delta": "weighing " }),
            json!({ "type": "response.reasoning_summary_text.delta", "item_id": "rs_1", "delta": "options" }),
            json!({ "type": "response.output_item.done", "item": {
                "type": "reasoning", "id": "rs_1",
                "summary": [{ "type": "summary_text", "text": "weighing options" }],
                "status": null,
                "encrypted_content": "gAAAA-encrypted-blob"
            } }),
            json!({ "type": "response.output_text.delta", "item_id": "msg_1", "delta": "answer" }),
            completed(json!({ "input_tokens": 3, "output_tokens": 7,
                "output_tokens_details": { "reasoning_tokens": 4 } })),
        ]);
        let out: Vec<StreamEvent> = out.into_iter().map(|r| r.unwrap()).collect();

        assert!(matches!(&out[0], StreamEvent::ThinkingSummaryDelta { text } if text == "weighing "));
        assert!(matches!(&out[1], StreamEvent::ThinkingSummaryDelta { text } if text == "options"));
        assert!(matches!(
            &out[2],
            StreamEvent::ThinkingEnd { opaque: Some(OpaquePayload::OpenAiResponses { item_id, encrypted_content }) }
                if item_id == "rs_1" && encrypted_content == "gAAAA-encrypted-blob"
        ));
        assert!(matches!(&out[3], StreamEvent::TextDelta { text } if text == "answer"));
        match &out[4] {
            StreamEvent::MessageEnd { usage, stop_reason } => {
                assert_eq!(*stop_reason, StopReason::EndTurn);
                assert_eq!(usage.reasoning_tokens, Some(4));
            }
            other => panic!("expected MessageEnd, got {other:?}"),
        }
        assert!(
            !out.iter().any(|e| matches!(e, StreamEvent::ThinkingStart)),
            "thinking blocks are created lazily — no ThinkingStart (§5.2)"
        );
        assert_eq!(out.len(), 5);
    }

    /// The gpt-oss reasoning family (`response.reasoning_text.delta`) is the
    /// VERBATIM channel — it maps to ThinkingDelta, unlike the summary family.
    #[test]
    fn gpt_oss_reasoning_text_family_maps_to_thinking_delta() {
        let mut state = ResponsesSseState::default();
        let out = parse_ok(
            &mut state,
            json!({ "type": "response.reasoning_text.delta", "item_id": "rs_1", "delta": "raw chain" }),
        );
        assert!(matches!(out.as_slice(), [StreamEvent::ThinkingDelta { text }] if text == "raw chain"));
    }

    /// The two reasoning delta families route to their two distinct events —
    /// the summary is display-only and must never masquerade as verbatim
    /// reasoning (the old conflation put summaries into block content).
    #[test]
    fn summary_family_maps_to_thinking_summary_delta() {
        let mut state = ResponsesSseState::default();
        let out = parse_ok(
            &mut state,
            json!({ "type": "response.reasoning_summary_text.delta", "item_id": "rs_1",
                    "summary_index": 0, "delta": "lossy summary" }),
        );
        assert!(matches!(
            out.as_slice(),
            [StreamEvent::ThinkingSummaryDelta { text }] if text == "lossy summary"
        ));
    }

    /// Successive summary PARTS stream with no separator — the boundary is a
    /// `summary_index` bump. The first delta of a new part gets a blank line
    /// prefixed so whole-line bold section titles stay whole-line; deltas
    /// within a part are untouched, and tracking is per item.
    #[test]
    fn summary_part_boundary_joins_with_blank_line() {
        let out = drive(vec![
            json!({ "type": "response.reasoning_summary_text.delta", "item_id": "rs_1",
                    "summary_index": 0, "delta": "**First**" }),
            json!({ "type": "response.reasoning_summary_text.delta", "item_id": "rs_1",
                    "summary_index": 0, "delta": " section." }),
            json!({ "type": "response.reasoning_summary_text.delta", "item_id": "rs_1",
                    "summary_index": 1, "delta": "**Second**" }),
            json!({ "type": "response.reasoning_summary_text.delta", "item_id": "rs_1",
                    "summary_index": 1, "delta": " section." }),
            json!({ "type": "response.output_item.done", "item": { "type": "reasoning", "id": "rs_1" } }),
            completed(json!({ "input_tokens": 1, "output_tokens": 2 })),
        ]);
        let out: Vec<StreamEvent> = out.into_iter().map(|r| r.unwrap()).collect();

        let texts: Vec<&str> = out
            .iter()
            .filter_map(|e| match e {
                StreamEvent::ThinkingSummaryDelta { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            texts,
            vec!["**First**", " section.", "\n\n**Second**", " section."],
            "only the new part's first delta carries the join"
        );
    }

    /// The part joiner tracks items independently: a second item starting at
    /// its own first part never inherits the first item's index history.
    #[test]
    fn summary_part_joining_is_per_item() {
        let mut state = ResponsesSseState::default();
        let _ = parse_ok(
            &mut state,
            json!({ "type": "response.reasoning_summary_text.delta", "item_id": "rs_1",
                    "summary_index": 1, "delta": "first item, part 1" }),
        );
        let out = parse(
            &mut state,
            json!({ "type": "response.reasoning_summary_text.delta", "item_id": "rs_2",
                    "summary_index": 0, "delta": "second item" }),
        );
        // rs_1 holds the open slot, so rs_2's delta defers — but the JOIN
        // decision happens before deferral, and must not prefix.
        assert!(out.is_empty());
        assert!(matches!(
            state.deferred_reasoning[0].deltas.as_slice(),
            [StreamEvent::ThinkingSummaryDelta { text }] if text == "second item"
        ));
    }

    /// Interleaved argument deltas for two parallel function calls: buffering
    /// by item id yields one contiguous Start→InputDelta→End run per call
    /// (completion order), after MessageEnd — never interleaved, because
    /// ingestion's tool tracker is single-slot.
    #[test]
    fn reordered_parallel_call_deltas_serialize_per_item() {
        let out = drive(vec![
            json!({ "type": "response.output_item.added", "item": {
                "type": "function_call", "id": "fc_1", "call_id": "call_1", "name": "alpha", "arguments": "" } }),
            json!({ "type": "response.output_item.added", "item": {
                "type": "function_call", "id": "fc_2", "call_id": "call_2", "name": "beta", "arguments": "" } }),
            // Deltas arrive interleaved and out of per-item order.
            json!({ "type": "response.function_call_arguments.delta", "item_id": "fc_2", "delta": "{\"b\":" }),
            json!({ "type": "response.function_call_arguments.delta", "item_id": "fc_1", "delta": "{\"a\":" }),
            json!({ "type": "response.function_call_arguments.delta", "item_id": "fc_2", "delta": "2}" }),
            json!({ "type": "response.function_call_arguments.delta", "item_id": "fc_1", "delta": "1}" }),
            json!({ "type": "response.output_item.done", "item": {
                "type": "function_call", "id": "fc_2", "call_id": "call_2", "name": "beta", "arguments": "{\"b\":2}" } }),
            json!({ "type": "response.output_item.done", "item": {
                "type": "function_call", "id": "fc_1", "call_id": "call_1", "name": "alpha", "arguments": "{\"a\":1}" } }),
            completed(json!({ "input_tokens": 1, "output_tokens": 2 })),
        ]);
        let out: Vec<StreamEvent> = out.into_iter().map(|r| r.unwrap()).collect();

        assert!(matches!(&out[0], StreamEvent::MessageEnd { stop_reason: StopReason::ToolUse, .. }));
        // Completion order: fc_2 closed first.
        assert!(matches!(&out[1], StreamEvent::ToolUseStart { id, name } if id == "call_2" && name == "beta"));
        assert!(matches!(&out[2], StreamEvent::ToolUseInputDelta { json } if json == "{\"b\":2}"));
        assert!(matches!(&out[3], StreamEvent::ToolUseEnd));
        assert!(matches!(&out[4], StreamEvent::ToolUseStart { id, name } if id == "call_1" && name == "alpha"));
        assert!(matches!(&out[5], StreamEvent::ToolUseInputDelta { json } if json == "{\"a\":1}"));
        assert!(matches!(&out[6], StreamEvent::ToolUseEnd));
        assert_eq!(out.len(), 7);
    }

    /// Two reasoning items whose deltas interleave: the second item's deltas
    /// defer while the first holds the slot, then flush as a contiguous
    /// ThinkingDelta…→ThinkingEnd run once the slot frees — one finalized
    /// block per item for ingestion's single-slot thinking tracker.
    #[test]
    fn interleaved_reasoning_items_emit_contiguous_runs() {
        let out = drive(vec![
            json!({ "type": "response.reasoning_summary_text.delta", "item_id": "rs_1", "delta": "first " }),
            json!({ "type": "response.reasoning_summary_text.delta", "item_id": "rs_2", "delta": "second " }),
            json!({ "type": "response.reasoning_summary_text.delta", "item_id": "rs_1", "delta": "item" }),
            json!({ "type": "response.reasoning_summary_text.delta", "item_id": "rs_2", "delta": "item" }),
            json!({ "type": "response.output_item.done", "item": { "type": "reasoning", "id": "rs_2" } }),
            json!({ "type": "response.output_item.done", "item": { "type": "reasoning", "id": "rs_1" } }),
            completed(json!({ "input_tokens": 1, "output_tokens": 2 })),
        ]);
        let out: Vec<StreamEvent> = out.into_iter().map(|r| r.unwrap()).collect();

        // rs_1 streams live; rs_2 defers, then flushes contiguously after
        // rs_1's ThinkingEnd (its own done arrived while rs_1 was open).
        assert!(matches!(&out[0], StreamEvent::ThinkingSummaryDelta { text } if text == "first "));
        assert!(matches!(&out[1], StreamEvent::ThinkingSummaryDelta { text } if text == "item"));
        assert!(matches!(&out[2], StreamEvent::ThinkingEnd { .. }));
        assert!(matches!(&out[3], StreamEvent::ThinkingSummaryDelta { text } if text == "second "));
        assert!(matches!(&out[4], StreamEvent::ThinkingSummaryDelta { text } if text == "item"));
        assert!(matches!(&out[5], StreamEvent::ThinkingEnd { .. }));
        assert!(matches!(&out[6], StreamEvent::MessageEnd { .. }));
        assert_eq!(out.len(), 7);
    }

    /// The §5.2/O-3 re-order hazard, verbatim: a summary delta arrives AFTER its
    /// item's own `output_item.done`. The late delta must append to that item's
    /// run — one contiguous `ThinkingDelta → ThinkingEnd` block — not reopen a
    /// spurious second reasoning block. Here `rs_1`'s done fires with no prior
    /// delta, then its summary races in late, then the terminal flushes it.
    #[test]
    fn late_reasoning_delta_after_item_done_appends_to_same_item() {
        let out = drive(vec![
            json!({ "type": "response.output_item.done", "item": { "type": "reasoning", "id": "rs_1" } }),
            json!({ "type": "response.reasoning_summary_text.delta", "item_id": "rs_1", "delta": "late thought" }),
            completed(json!({ "input_tokens": 1, "output_tokens": 2 })),
        ]);
        let out: Vec<StreamEvent> = out.into_iter().map(|r| r.unwrap()).collect();
        // Exactly one contiguous run for the single logical item — no reopen.
        assert!(matches!(&out[0], StreamEvent::ThinkingSummaryDelta { text } if text == "late thought"));
        assert!(matches!(&out[1], StreamEvent::ThinkingEnd { .. }));
        assert!(matches!(&out[2], StreamEvent::MessageEnd { .. }));
        assert_eq!(
            out.iter().filter(|e| matches!(e, StreamEvent::ThinkingEnd { .. })).count(),
            1,
            "one ThinkingEnd — the late delta did not split off a second block"
        );
    }

    /// `response.failed` after partial text already streamed: the partial
    /// TextDelta is delivered, then the terminal `LlmError::Api` — the parser
    /// surfaces the error rather than fabricating a MessageEnd. (Ingestion
    /// discards the uncommitted streaming block on the resulting terminal
    /// `ProviderResponse::Error`, mirroring the recoverable-drop cleanup.)
    #[test]
    fn failed_after_partial_text_yields_delta_then_terminal_error() {
        let out = drive(vec![
            json!({ "type": "response.output_text.delta", "item_id": "msg_1", "delta": "partial pre-failure" }),
            json!({ "type": "response.failed", "response": {
                "status": "failed",
                "error": { "code": "server_error", "message": "boom" },
                "usage": null
            } }),
        ]);
        assert!(matches!(&out[0], Ok(StreamEvent::TextDelta { text }) if text == "partial pre-failure"));
        assert!(
            matches!(&out[1], Err(e @ LlmError::Api { .. }) if !e.is_recoverable()),
            "terminal, non-recoverable — no MessageEnd fabricated over the failure"
        );
        assert_eq!(out.len(), 2);
    }

    /// A reasoning item whose `output_item.done` was never followed by an end
    /// (or whose deltas were still deferred) is flushed before MessageEnd —
    /// streamed reasoning is never lost at the terminal.
    #[test]
    fn terminal_flushes_open_reasoning_before_message_end() {
        let out = drive(vec![
            json!({ "type": "response.reasoning_summary_text.delta", "item_id": "rs_1", "delta": "dangling" }),
            completed(json!({ "input_tokens": 1, "output_tokens": 2 })),
        ]);
        let out: Vec<StreamEvent> = out.into_iter().map(|r| r.unwrap()).collect();
        assert!(matches!(&out[0], StreamEvent::ThinkingSummaryDelta { text } if text == "dangling"));
        assert!(matches!(&out[1], StreamEvent::ThinkingEnd { opaque: None }));
        assert!(matches!(&out[2], StreamEvent::MessageEnd { .. }));
    }

    /// A reasoning item whose `done` carries no `encrypted_content` (include
    /// not honored / non-reasoning tier) finalizes with NO payload — never a
    /// fabricated blob.
    #[test]
    fn reasoning_item_without_encrypted_content_ends_with_no_payload() {
        let out = drive(vec![
            json!({ "type": "response.reasoning_summary_text.delta", "item_id": "rs_1", "delta": "thought" }),
            json!({ "type": "response.output_item.done", "item": {
                "type": "reasoning", "id": "rs_1",
                "summary": [{ "type": "summary_text", "text": "thought" }],
                "status": null
            } }),
            completed(json!({ "input_tokens": 1, "output_tokens": 2 })),
        ]);
        let out: Vec<StreamEvent> = out.into_iter().map(|r| r.unwrap()).collect();
        assert!(matches!(&out[1], StreamEvent::ThinkingEnd { opaque: None }));
    }

    /// A deferred reasoning item (its `done` fired while another item held
    /// the slot) keeps its captured payload through the buffer: the flushed
    /// run's ThinkingEnd carries it.
    #[test]
    fn deferred_reasoning_item_keeps_its_payload_through_the_buffer() {
        let out = drive(vec![
            json!({ "type": "response.reasoning_summary_text.delta", "item_id": "rs_1", "delta": "first" }),
            json!({ "type": "response.reasoning_summary_text.delta", "item_id": "rs_2", "delta": "second" }),
            json!({ "type": "response.output_item.done", "item": {
                "type": "reasoning", "id": "rs_2", "encrypted_content": "blob-2" } }),
            json!({ "type": "response.output_item.done", "item": {
                "type": "reasoning", "id": "rs_1", "encrypted_content": "blob-1" } }),
            completed(json!({ "input_tokens": 1, "output_tokens": 2 })),
        ]);
        let out: Vec<StreamEvent> = out.into_iter().map(|r| r.unwrap()).collect();

        // rs_1 closes live with blob-1; rs_2's buffered run flushes with blob-2.
        assert!(matches!(
            &out[1],
            StreamEvent::ThinkingEnd { opaque: Some(OpaquePayload::OpenAiResponses { item_id, encrypted_content }) }
                if item_id == "rs_1" && encrypted_content == "blob-1"
        ));
        assert!(matches!(&out[2], StreamEvent::ThinkingSummaryDelta { text } if text == "second"));
        assert!(matches!(
            &out[3],
            StreamEvent::ThinkingEnd { opaque: Some(OpaquePayload::OpenAiResponses { item_id, encrypted_content }) }
                if item_id == "rs_2" && encrypted_content == "blob-2"
        ));
    }

    /// `response.status` is a six-value enum: non-terminal statuses riding a
    /// terminal-named event are ignored (never fabricate an end-of-turn), and
    /// a terminal `cancelled` is a terminal error.
    #[test]
    fn six_status_enum_handled_exhaustively() {
        let mut state = ResponsesSseState::default();
        for status in ["queued", "in_progress"] {
            let out = parse(
                &mut state,
                json!({ "type": "response.completed", "response": { "status": status } }),
            );
            assert!(out.is_empty(), "{status} on a terminal event is ignored");
        }

        let out = parse(
            &mut state,
            json!({ "type": "response.failed", "response": { "status": "cancelled" } }),
        );
        assert!(
            matches!(&out[0], Err(LlmError::Api { message, .. }) if message.contains("cancelled")),
            "terminal cancelled is an error"
        );
    }
}

/// §8.3 OpenAI Responses replay: a stored `OpenAiResponses` payload renders
/// as a verbatim `reasoning` input item — id preserved, summary from the
/// stored text, constant-null status, encrypted blob intact — placed before
/// its function_call, gated on the variant and the §8.5 knob.
#[cfg(test)]
mod reasoning_echo_replay_tests {
    use super::*;
    use crate::chat::{Block, Role as ChatRole};

    fn blocks_with_payload(payload: &OpaquePayload) -> Vec<Block> {
        let mut thinking = serde_json::Map::new();
        thinking.insert("content".into(), Value::String("weighing options".into()));
        thinking.insert("opaque".into(), serde_json::to_value(payload).unwrap());
        let mut tool_call = serde_json::Map::new();
        for (k, v) in [("tool_call_id", "call_1"), ("name", "search"), ("input", "{}")] {
            tool_call.insert(k.into(), Value::String(v.into()));
        }
        let mut tool_result = serde_json::Map::new();
        for (k, v) in [("tool_call_id", "call_1"), ("content", "result data")] {
            tool_result.insert(k.into(), Value::String(v.into()));
        }
        vec![
            Block { id: 1, role: Some(ChatRole::Assistant), block_type: "thinking".into(), created_at: String::new(), fields: thinking },
            Block { id: 2, role: Some(ChatRole::Assistant), block_type: "tool_call".into(), created_at: String::new(), fields: tool_call },
            Block { id: 3, role: Some(ChatRole::Assistant), block_type: "tool_result".into(), created_at: String::new(), fields: tool_result },
        ]
    }

    fn input_for(payload: &OpaquePayload, include: bool) -> (Value, bool) {
        let messages = super::super::render::blocks_to_messages(&blocks_with_payload(payload));
        let (_, items, carried) = convert_input(&messages, include);
        (serde_json::to_value(&items).expect("items serialize"), carried)
    }

    fn openai_payload() -> OpaquePayload {
        OpaquePayload::OpenAiResponses {
            item_id: "rs_abc".into(),
            encrypted_content: "gAAAA-blob".into(),
        }
    }

    /// Golden (§5.3/§8.3): the verbatim reasoning item, id included, PRECEDES
    /// its function_call — dropping or reordering it is the documented
    /// "reasoning item provided without its required following item" failure.
    #[test]
    fn openai_payload_replays_verbatim_reasoning_item_before_its_call() {
        let (items, carried) = input_for(&openai_payload(), true);
        assert!(carried, "the build reports the replayed payload (§8.5)");

        let expected = serde_json::json!([
            {
                "type": "reasoning",
                "id": "rs_abc",
                "summary": [{ "type": "summary_text", "text": "weighing options" }],
                "status": null,
                "encrypted_content": "gAAAA-blob"
            },
            { "type": "function_call", "call_id": "call_1", "name": "search", "arguments": "{}" },
            { "type": "function_call_output", "call_id": "call_1", "output": "result data" }
        ]);
        assert_eq!(items, expected);
    }

    /// §8.1/§8.3 verbatim ordering: two reasoning+function_call pairs in ONE
    /// contiguous assistant group must replay in their exact interleaved block
    /// order — [ReasoningA, CallA, ReasoningB, CallB] — never regrouped by type
    /// to [ReasoningA, ReasoningB, CallA, CallB], which strands each reasoning
    /// item from its required following item and 400s the Responses API.
    #[test]
    fn multi_pair_turn_preserves_interleaved_item_order() {
        let block = |id: i64, block_type: &str, pairs: &[(&str, &str)]| {
            let mut fields = serde_json::Map::new();
            for (k, v) in pairs {
                fields.insert((*k).into(), Value::String((*v).into()));
            }
            Block {
                id,
                role: Some(ChatRole::Assistant),
                block_type: block_type.into(),
                created_at: String::new(),
                fields,
            }
        };
        let reasoning = |id: i64, item: &str, text: &str, blob: &str| {
            let mut fields = serde_json::Map::new();
            fields.insert("content".into(), Value::String(text.into()));
            fields.insert(
                "opaque".into(),
                serde_json::to_value(OpaquePayload::OpenAiResponses {
                    item_id: item.into(),
                    encrypted_content: blob.into(),
                })
                .unwrap(),
            );
            Block {
                id,
                role: Some(ChatRole::Assistant),
                block_type: "thinking".into(),
                created_at: String::new(),
                fields,
            }
        };
        let blocks = vec![
            reasoning(1, "rs_a", "step one", "blob-a"),
            block(2, "tool_call", &[("tool_call_id", "call_a"), ("name", "search"), ("input", "{}")]),
            reasoning(3, "rs_b", "step two", "blob-b"),
            block(4, "tool_call", &[("tool_call_id", "call_b"), ("name", "fetch"), ("input", "{}")]),
        ];
        let messages = super::super::render::blocks_to_messages(&blocks);
        let (_, items, carried) = convert_input(&messages, true);
        let items = serde_json::to_value(&items).unwrap();
        assert!(carried);

        let expected = serde_json::json!([
            { "type": "reasoning", "id": "rs_a", "summary": [{ "type": "summary_text", "text": "step one" }], "status": null, "encrypted_content": "blob-a" },
            { "type": "function_call", "call_id": "call_a", "name": "search", "arguments": "{}" },
            { "type": "reasoning", "id": "rs_b", "summary": [{ "type": "summary_text", "text": "step two" }], "status": null, "encrypted_content": "blob-b" },
            { "type": "function_call", "call_id": "call_b", "name": "fetch", "arguments": "{}" }
        ]);
        assert_eq!(items, expected);
    }

    /// §8.3 variant gate: a foreign-variant payload (Anthropic) on the
    /// Responses renderer is OMITTED — the reasoning text folds into a plain
    /// message, no reasoning item, no adapted blob.
    #[test]
    fn foreign_variant_payload_is_omitted() {
        let payload = OpaquePayload::Anthropic { signature: "FOREIGN-SIG".into() };
        let (items, carried) = input_for(&payload, true);
        assert!(!carried);
        assert_eq!(items[0]["type"], "message");
        assert_eq!(items[0]["content"], "weighing options");
        assert!(!items.to_string().contains("FOREIGN-SIG"));
        assert!(!items.to_string().contains("\"reasoning\""));
    }

    /// The §8.5 knob: payloads suppressed ⇒ text-only degradation, and the
    /// build reports no payloads.
    #[test]
    fn knob_off_folds_reasoning_to_message_text() {
        let (items, carried) = input_for(&openai_payload(), false);
        assert!(!carried);
        assert_eq!(items[0]["type"], "message");
        assert_eq!(items[0]["content"], "weighing options");
        assert!(!items.to_string().contains("gAAAA-blob"));
    }
}

#[cfg(test)]
mod registry_tests {
    use super::*;
    use crate::llm::registry::ProviderRegistry;

    /// §4.1 type_id continuity: `"openai"` resolves to the Responses module —
    /// persisted provider instances rebind without migration.
    #[tokio::test]
    async fn type_id_openai_resolves_to_responses_module() {
        let store = crate::store::Store::in_memory().unwrap();
        let mut registry = ProviderRegistry::new();
        registry.register(Box::new(OpenAiModule::new(store.tx()).await));

        let module = registry.get("openai").expect("openai type resolves");
        assert_eq!(module.type_id(), "openai");
        assert_eq!(module.display_name(), "OpenAI");
    }
}
