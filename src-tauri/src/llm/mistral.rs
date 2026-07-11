//! The Mistral provider module (La Plateforme, `type_id "mistral"`).
//!
//! Mistral speaks the OpenAI-compatible chat-completions wire format, so this
//! module composes with the generic chat base (`openai.rs`) through its vendor
//! seams — everything Mistral-specific lives here, per Provider Module
//! Isolation (docs/reasoning-subsystem.md §4.1, §6.2):
//!
//! - **Ingest:** while thinking, `delta.content` is a *list* of typed chunks
//!   (ThinkChunk / TextChunk) instead of the plain string — decoded by
//!   [`decode_mistral_content`]. The raw wire JSON is not officially
//!   documented (O-4), so the decoder is deliberately defensive.
//! - **Effort:** `reasoning_effort` is a hard binary — the API accepts only
//!   `"none"` and `"high"` (anything else is a 422).
//! - **Capability:** `/v1/models` carries no reasoning metadata, so the
//!   picker capability comes from a hardcoded slug map.

use std::future::Future;
use std::pin::Pin;

use reqwest::header::HeaderMap;
use serde::Serialize;
use serde_json::Value;

use crate::store::StoreError;

use super::LlmProvider;
use super::openai::{
    AssistantTextPart, OpenAiProvider, SseState, WireMessageContent, decode_string_content,
    fold_assistant_content, provider_from_config,
};
use super::provider_module::{self, ProviderModule, StreamContext, StreamOutput};
use super::types::*;

const MISTRAL_BASE_URL: &str = "https://api.mistral.ai/v1";

/// The chat base configured for Mistral: La Plateforme's endpoint, the binary
/// effort translation, the typed-chunk content decoder, the unit echo tag,
/// the ThinkChunk replay encoder, and a fixed vendor label (Mistral model ids
/// carry no `vendor/` prefix).
fn mistral_provider(api_key: String, base_url: Option<String>) -> OpenAiProvider {
    OpenAiProvider::with_headers(api_key, base_url, MISTRAL_BASE_URL, HeaderMap::new())
        .effort_translation(mistral_reasoning_effort)
        .content_decoder(decode_mistral_content)
        .thinking_end_payload(mistral_thinking_end_payload)
        .assistant_content_encoder(mistral_assistant_content)
        .vendor_label("Mistral")
}

/// §8.3: Mistral has no extra continuity blob — the stored thinking text
/// itself is the payload, so a closing thinking run carries just the unit
/// tag. The tag alone gates replay (the ThinkChunk is rebuilt from the
/// block's content on the next turn).
fn mistral_thinking_end_payload(_state: &mut SseState) -> Option<OpaquePayload> {
    Some(OpaquePayload::Mistral)
}

/// Mistral's typed assistant-content chunks (§8.3 wire-shape note): the
/// module owns this shape — the chat base's `WireMessageContent::Chunks`
/// carries it opaquely and never constructs it.
#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum MistralChunk {
    Thinking { thinking: Vec<MistralTextChunk> },
    Text { text: String },
}

#[derive(Serialize)]
struct MistralTextChunk {
    r#type: &'static str,
    text: String,
}

impl MistralTextChunk {
    fn new(text: &str) -> Self {
        Self { r#type: "text", text: text.to_string() }
    }
}

/// The Mistral [`super::openai::AssistantContentEncoder`]: when the group
/// carries reasoning tagged `OpaquePayload::Mistral` (and the §8.5 knob
/// admits payloads), the assistant `content` becomes the typed chunk array —
/// `[{type:"thinking", thinking:[{type:"text", text}]}, {type:"text", …}]` —
/// echoing the ThinkChunk verbatim (§8.1: stripping it degrades quality).
/// Otherwise it degrades to the base's plain text fold. Foreign-variant
/// payloads are omitted (their text becomes a plain text chunk), per §8.3.
fn mistral_assistant_content(
    parts: &[AssistantTextPart<'_>],
    include_reasoning_payloads: bool,
) -> (Option<WireMessageContent>, bool) {
    let replayable = include_reasoning_payloads
        && parts.iter().any(|p| {
            matches!(p, AssistantTextPart::Reasoning { opaque: Some(OpaquePayload::Mistral), .. })
        });
    if !replayable {
        return fold_assistant_content(parts, include_reasoning_payloads);
    }

    let chunks = parts
        .iter()
        .map(|part| {
            let chunk = match part {
                AssistantTextPart::Reasoning { text, opaque: Some(OpaquePayload::Mistral) } => {
                    MistralChunk::Thinking { thinking: vec![MistralTextChunk::new(text)] }
                }
                AssistantTextPart::Reasoning { text, .. } | AssistantTextPart::Text(text) => {
                    MistralChunk::Text { text: (*text).to_string() }
                }
            };
            serde_json::to_value(chunk).expect("mistral chunk serializes")
        })
        .collect();
    (Some(WireMessageContent::Chunks(chunks)), true)
}

/// Mistral's `reasoning_effort` is a hard binary: the API accepts **only**
/// `"none"` and `"high"` — anything else returns HTTP 422 ("Input should be
/// 'none' or 'high'"). Exhaustive over [`ReasoningLevel`] per the project
/// contract (`DECISIONS.md` → "Reasoning Effort"); `Max` maps to the highest
/// available effort, matching the established Kimi pattern. Sent explicitly
/// whenever a level is selected — the API's default when omitted is
/// undocumented.
fn mistral_reasoning_effort(level: ReasoningLevel) -> Option<String> {
    use ReasoningLevel::*;
    let effort = match level {
        High | XHigh | Medium | Max => "high",
        Off | Low | Minimal | Auto => "none",
    };
    Some(effort.to_string())
}

/// Mistral's `/v1/models` has no reasoning metadata (its ModelCapabilities is
/// all booleans), so capability is a slug map (§6.2). The picker offers only
/// the honest set `{Off, High}` — each level maps 1:1 onto the wire binary,
/// never a "Medium" that silently becomes high. Every other slug exposes no
/// reasoning control.
fn mistral_reasoning_for_slug(model_id: &str) -> ReasoningCapability {
    use ReasoningLevel::*;
    match model_id {
        "mistral-medium-3-5" | "mistral-small-latest" => {
            ReasoningCapability::new(vec![Off, High])
        }
        _ => ReasoningCapability::default(),
    }
}

/// Decode Mistral's `delta.content` (§6.2, defensive per O-4):
///
/// - a plain **string** — the answer phase, and the whole stream in
///   `reasoning_effort: "none"` mode — decodes exactly like the chat base;
/// - a **list** of typed chunks is walked in order by `type`: `"thinking"`
///   entries become ThinkingDelta (their `.thinking` is itself a list of
///   `{type:"text", text}` chunks, concatenated), `"text"` entries become
///   TextDelta, closing the open thinking block at the first one. Unknown
///   entry types are tolerated and skipped.
///
/// The decoder never depends on a single mixed transition chunk — thinking
/// and text entries may share one list or arrive split across any number of
/// deltas; [`SseState::close_reasoning`] fires exactly once either way.
fn decode_mistral_content(content: &Value, state: &mut SseState) -> Vec<StreamEvent> {
    let Some(entries) = content.as_array() else {
        return decode_string_content(content, state);
    };

    let mut events = vec![];
    for entry in entries {
        match entry["type"].as_str() {
            Some("thinking") => {
                let text = think_chunk_text(entry);
                if !text.is_empty() {
                    state.open_reasoning();
                    events.push(StreamEvent::ThinkingDelta { text });
                }
            }
            Some("text") => {
                if let Some(text) = entry["text"].as_str()
                    && !text.is_empty()
                {
                    events.extend(state.close_reasoning());
                    events.push(StreamEvent::TextDelta { text: text.to_string() });
                }
            }
            _ => {}
        }
    }
    events
}

/// Concatenate a ThinkChunk's `.thinking` list of `{type:"text", text}`
/// chunks. Defensive fallback: a plain-string `.thinking` (the wire shape is
/// uncertain, O-4) is taken verbatim.
fn think_chunk_text(entry: &Value) -> String {
    let thinking = &entry["thinking"];
    if let Some(chunks) = thinking.as_array() {
        return chunks.iter().filter_map(|c| c["text"].as_str()).collect();
    }
    thinking.as_str().unwrap_or_default().to_string()
}

// --- ProviderModule ---

pub struct MistralModule {
    store: super::http_store::HttpProviderStore,
}

impl MistralModule {
    pub async fn new(tx: crate::store::StoreTx) -> Self {
        let store = super::http_store::HttpProviderStore::new(tx, "mistral", "provider_mistral")
            .await
            .expect("mistral domain migration failed");
        Self { store }
    }
}

impl ProviderModule for MistralModule {
    fn type_id(&self) -> &'static str {
        "mistral"
    }

    fn display_name(&self) -> &'static str {
        "Mistral"
    }

    fn description(&self) -> &'static str {
        "Mistral models via La Plateforme"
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

    fn bind(&self, _conversation_id: i64, _provider_id: String, config: Value) -> (ProviderTx, ProviderRx) {
        let (req_tx, req_rx) = tokio::sync::mpsc::unbounded_channel();
        let (resp_tx, resp_rx) = tokio::sync::mpsc::unbounded_channel();

        let api_key = config["api_key"].as_str().unwrap_or("").to_string();
        let base_url = config["base_url"].as_str().map(String::from);

        tokio::spawn(provider_module::run_http_bind_loop_with_replay(
            req_rx,
            resp_tx,
            move |blocks, selector, tools, reasoning, include_reasoning_payloads| {
                let model = match selector {
                    ModelSelector::Specific(m) => m,
                    ModelSelector::Lightweight => "mistral-small-latest".into(),
                };
                let provider = mistral_provider(api_key.clone(), base_url.clone());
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
            let provider = provider_from_config(&ctx.config, "mistral", mistral_provider)?;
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
            // Mistral: /v1/models carries no reasoning metadata — capability
            // comes from the slug map alone (§6.2).
            provider_from_config(&config, "mistral", mistral_provider)?
                .list_models_with(|m| mistral_reasoning_for_slug(&m.id))
                .await
        })
    }
}

/// Fixtures for the defensive typed-chunk decoder (§6.2/O-4), driven through
/// the full chat-base parser so the shared machinery (probe, boundary,
/// deferral) is exercised exactly as in production.
#[cfg(test)]
mod mistral_parser_tests {
    use super::*;
    use super::super::openai::parse_sse_chunk;
    use serde_json::json;

    fn state() -> SseState {
        SseState::new(decode_mistral_content, mistral_thinking_end_payload)
    }

    fn parse(chunk: Value, state: &mut SseState) -> Vec<StreamEvent> {
        parse_sse_chunk(&chunk.to_string(), state)
            .into_iter()
            .map(|r| r.expect("chunk parses cleanly"))
            .collect()
    }

    /// The answer phase: `delta.content` is a plain string, decoded exactly
    /// like the chat base.
    #[test]
    fn plain_string_content_is_text_delta() {
        let mut state = state();
        let events = parse(
            json!({ "choices": [{ "delta": { "content": "hello" } }] }),
            &mut state,
        );
        assert!(matches!(events.as_slice(), [StreamEvent::TextDelta { text }] if text == "hello"));
    }

    /// `reasoning_effort: "none"` mode: no chunks ever appear — the whole
    /// stream is ordinary text and the finish chunk carries no ThinkingEnd.
    #[test]
    fn none_mode_plain_string_parses_as_ordinary_text() {
        let mut state = state();
        let events = parse(
            json!({ "choices": [{ "delta": { "content": "direct answer" } }] }),
            &mut state,
        );
        assert!(matches!(events.as_slice(), [StreamEvent::TextDelta { text }] if text == "direct answer"));

        let finish = parse(
            json!({ "choices": [{ "delta": {}, "finish_reason": "stop" }] }),
            &mut state,
        );
        assert!(finish.is_empty(), "no thinking block to close, MessageEnd deferred");
    }

    /// A list of ThinkChunks: each entry's `.thinking` texts concatenate into
    /// one ThinkingDelta.
    #[test]
    fn think_chunk_list_concatenates_thinking_texts() {
        let mut state = state();
        let events = parse(
            json!({ "choices": [{ "delta": { "content": [
                { "type": "thinking", "thinking": [
                    { "type": "text", "text": "step one " },
                    { "type": "text", "text": "step two" }
                ] }
            ] } }] }),
            &mut state,
        );
        assert!(matches!(
            events.as_slice(),
            [StreamEvent::ThinkingDelta { text }] if text == "step one step two"
        ));
    }

    /// The (inferred, O-4) mixed transition chunk — one list holding the
    /// closing ThinkChunk and the first TextChunk — yields exactly one
    /// ThinkingEnd at the boundary, in order.
    #[test]
    fn mixed_transition_list_emits_single_thinking_end() {
        let mut state = state();
        let events = parse(
            json!({ "choices": [{ "delta": { "content": [
                { "type": "thinking", "thinking": [{ "type": "text", "text": "done pondering" }] },
                { "type": "text", "text": "the answer" }
            ] } }] }),
            &mut state,
        );
        assert!(matches!(
            events.as_slice(),
            [
                StreamEvent::ThinkingDelta { text: thinking },
                StreamEvent::ThinkingEnd { opaque: Some(OpaquePayload::Mistral) },
                StreamEvent::TextDelta { text },
            ] if thinking == "done pondering" && text == "the answer"
        ));
    }

    /// Thinking split across multiple deltas accumulates; the single
    /// ThinkingEnd fires at the first text — whether that text arrives in a
    /// later list or as a plain answer-phase string.
    #[test]
    fn thinking_split_across_deltas_ends_once_at_first_text() {
        let mut state = state();
        let first = parse(
            json!({ "choices": [{ "delta": { "content": [
                { "type": "thinking", "thinking": [{ "type": "text", "text": "part one" }] }
            ] } }] }),
            &mut state,
        );
        assert!(matches!(first.as_slice(), [StreamEvent::ThinkingDelta { text }] if text == "part one"));

        let second = parse(
            json!({ "choices": [{ "delta": { "content": [
                { "type": "thinking", "thinking": [{ "type": "text", "text": " part two" }] }
            ] } }] }),
            &mut state,
        );
        assert!(matches!(second.as_slice(), [StreamEvent::ThinkingDelta { text }] if text == " part two"));

        // Answer phase reverts to a plain string: one ThinkingEnd — tagged
        // with the unit Mistral payload (§8.3) — then text.
        let third = parse(
            json!({ "choices": [{ "delta": { "content": "answer" } }] }),
            &mut state,
        );
        assert!(matches!(
            third.as_slice(),
            [StreamEvent::ThinkingEnd { opaque: Some(OpaquePayload::Mistral) }, StreamEvent::TextDelta { text }]
                if text == "answer"
        ));

        // No second ThinkingEnd afterwards.
        let fourth = parse(
            json!({ "choices": [{ "delta": { "content": " more" } }] }),
            &mut state,
        );
        assert!(matches!(fourth.as_slice(), [StreamEvent::TextDelta { text }] if text == " more"));
    }

    /// Defensive (O-4): unknown entry types are skipped, and a plain-string
    /// `.thinking` is taken verbatim.
    #[test]
    fn decoder_tolerates_unknown_entries_and_string_thinking() {
        let mut state = state();
        let events = parse(
            json!({ "choices": [{ "delta": { "content": [
                { "type": "future_widget", "data": 42 },
                { "type": "thinking", "thinking": "bare string" }
            ] } }] }),
            &mut state,
        );
        assert!(matches!(
            events.as_slice(),
            [StreamEvent::ThinkingDelta { text }] if text == "bare string"
        ));
    }
}

#[cfg(test)]
mod mistral_request_tests {
    use super::*;
    use serde_json::json;

    /// The wire value is only ever "none" or "high" — Mistral 422s anything
    /// else. Sweeps every level so a new variant can't silently ship an
    /// invalid value.
    #[test]
    fn effort_translation_sweeps_all_levels_to_binary() {
        use ReasoningLevel::*;
        for (level, expected) in [
            (Off, "none"),
            (Auto, "none"),
            (Minimal, "none"),
            (Low, "none"),
            (Medium, "high"),
            (High, "high"),
            (XHigh, "high"),
            (Max, "high"),
        ] {
            assert_eq!(
                mistral_reasoning_effort(level).as_deref(),
                Some(expected),
                "{level:?} must map into the wire binary"
            );
        }
    }

    /// End-to-end request pin: the binary effort flows through the chat
    /// base's translation seam onto the wire, alongside the usage opt-in.
    #[test]
    fn request_carries_binary_effort_and_usage_opt_in() {
        let provider = mistral_provider("test-key".into(), None);
        let request = CompletionRequest {
            model: "mistral-medium-3-5".into(),
            messages: vec![],
            tools: vec![],
            max_tokens: None,
            temperature: None,
            stream: true,
            reasoning: Some(ReasoningLevel::Max),
        };
        let body = serde_json::to_value(provider.build_request_body(&request, true, true).0)
            .expect("request serializes");
        assert_eq!(body["reasoning_effort"], "high");
        assert_eq!(body["stream_options"], json!({ "include_usage": true }));
    }

    /// The slug map: exactly the two documented reasoning slugs get the
    /// honest {Off, High} picker; everything else exposes no control.
    #[test]
    fn slug_map_grants_capability_to_exactly_two_slugs() {
        use ReasoningLevel::*;
        for slug in ["mistral-medium-3-5", "mistral-small-latest"] {
            assert_eq!(mistral_reasoning_for_slug(slug).levels, vec![Off, High]);
        }
        for slug in ["mistral-large-latest", "codestral-latest", "open-mistral-nemo", ""] {
            assert!(mistral_reasoning_for_slug(slug).is_empty(), "{slug:?} must have no picker");
        }
    }
}

/// §8.3 Mistral replay: a thinking block tagged `OpaquePayload::Mistral`
/// rebuilds as the module's typed ThinkChunk array on the assistant message.
#[cfg(test)]
mod mistral_replay_tests {
    use super::*;
    use crate::chat::{Block, Role as ChatRole};
    use serde_json::json;

    fn blocks_with_payload(payload: &OpaquePayload) -> Vec<Block> {
        let mut thinking = serde_json::Map::new();
        thinking.insert("content".into(), Value::String("pondered deeply".into()));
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

    fn body_for(payload: &OpaquePayload, include: bool) -> (Value, bool) {
        let provider = mistral_provider("test-key".into(), None);
        let request = CompletionRequest {
            model: "mistral-medium-3-5".into(),
            messages: super::super::render::blocks_to_messages(&blocks_with_payload(payload)),
            tools: vec![],
            max_tokens: None,
            temperature: None,
            stream: true,
            reasoning: None,
        };
        let (body, carried) = provider.build_request_body(&request, true, include);
        (serde_json::to_value(body).expect("body serializes"), carried)
    }

    /// Golden (§8.3): the assistant `content` becomes the typed array —
    /// ThinkChunk rebuilt from the stored thinking text, then the answer as a
    /// TextChunk — Mistral's own wire type, owned by this module.
    #[test]
    fn mistral_payload_rebuilds_typed_chunk_content() {
        let (body, carried) = body_for(&OpaquePayload::Mistral, true);
        assert!(carried, "the build reports the replayed ThinkChunk (§8.5)");
        assert_eq!(
            body["messages"][0]["content"],
            json!([
                { "type": "thinking", "thinking": [{ "type": "text", "text": "pondered deeply" }] },
                { "type": "text", "text": "the answer" }
            ])
        );
        assert_eq!(body["messages"][0]["role"], "assistant");
    }

    /// §8.3 variant gate: a foreign-variant payload (OpenRouter) on the
    /// Mistral renderer is OMITTED — plain string fold, nothing adapted, and
    /// no reasoning_details sibling either (Mistral doesn't echo details).
    #[test]
    fn foreign_variant_payload_is_omitted() {
        let payload = OpaquePayload::OpenRouter {
            entries: vec![ReasoningDetailEntry {
                position: 0,
                entry_type: "reasoning.text".into(),
                entry_id: None,
                upstream_format: "anthropic-claude-v1".into(),
                index: None,
                content: "foreign".into(),
                signature: None,
            }],
        };
        let (body, carried) = body_for(&payload, true);
        assert!(!carried);
        assert_eq!(body["messages"][0]["content"], "pondered deeply\nthe answer");
        assert!(body["messages"][0].get("reasoning_details").is_none());
    }

    /// The §8.5 knob: payloads suppressed ⇒ the same plain text fold as a
    /// vendor with no echo, and no payload reported.
    #[test]
    fn knob_off_folds_to_plain_text() {
        let (body, carried) = body_for(&OpaquePayload::Mistral, false);
        assert!(!carried);
        assert_eq!(body["messages"][0]["content"], "pondered deeply\nthe answer");
    }
}
