use std::pin::Pin;

use futures::Stream;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub type EventStream = Pin<Box<dyn Stream<Item = Result<StreamEvent, LlmError>> + Send>>;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompletionRequest {
    pub model: String,
    pub messages: Vec<Message>,
    #[serde(default)]
    pub tools: Vec<ToolDefinition>,
    pub max_tokens: Option<u32>,
    #[serde(default)]
    pub temperature: Option<f32>,
    #[serde(default)]
    pub stream: bool,
    /// Selected reasoning level, or None to defer to the provider's default.
    /// Each provider's request builder translates it to its API parameter.
    #[serde(default)]
    pub reasoning: Option<ReasoningLevel>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompletionResponse {
    pub content: Vec<ContentPart>,
    pub usage: Usage,
    pub stop_reason: StopReason,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    pub content: MessageContent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    System,
    User,
    Assistant,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MessageContent {
    Text(String),
    Parts(Vec<ContentPart>),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentPart {
    Text {
        text: String,
    },
    /// A first-class reasoning part — never stringified into `Text`. `text` is
    /// the human-visible reasoning/summary; `opaque` is the provider-native
    /// continuity blob (§8), `None` for vendors without one. In Stage 1 `opaque`
    /// is always `None` and renderers emit `text` exactly as they emit `Text`.
    Reasoning {
        text: String,
        opaque: Option<OpaquePayload>,
    },
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    ToolResult {
        tool_use_id: String,
        content: String,
    },
}

/// The provider-native continuity payload for one reasoning block. Opaque to the
/// core: captured from the stream, replayed faithfully, never interpreted. Shaped
/// per vendor because the vendors' payloads are structurally different — a flat
/// `{format, data}` scalar cannot hold OpenRouter's multi-entry array verbatim.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OpaquePayload {
    /// `encrypted_content` + the server-assigned reasoning-item id (`rs_…`),
    /// both required for verbatim item replay (§8.1).
    OpenAiResponses { item_id: String, encrypted_content: String },
    /// The thinking block's signature, echoed as a native thinking block.
    Anthropic { signature: String },
    /// The full `reasoning_details` entries, decomposed (order-preserving) so the
    /// array can be rebuilt and format-gated per entry (§8.3). Documented entry
    /// fields only [uncertain: undocumented extra fields would be dropped — O-6].
    OpenRouter { entries: Vec<ReasoningDetailEntry> },
    /// No extra payload: the ThinkChunk is rebuilt from the block's stored
    /// thinking text itself (§8.1) — the tag alone gates replay.
    Mistral,
}

/// One `reasoning_details` entry, relational (every datum its own field —
/// `DECISIONS.md` "no JSON blobs"). `entry_type` ∈ {reasoning.text,
/// reasoning.summary, reasoning.encrypted}; `content` holds the variant's
/// text/summary/data; `upstream_format` is the per-entry discriminator (e.g.
/// google-gemini-v1) that drives the replay filter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReasoningDetailEntry {
    /// Array order, preserved for verbatim rebuild.
    pub position: u32,
    pub entry_type: String,
    pub entry_id: Option<String>,
    pub upstream_format: String,
    pub index: Option<u32>,
    pub content: String,
    /// `reasoning.text` may carry one.
    pub signature: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    EndTurn,
    ToolUse,
    MaxTokens,
    /// The provider's content filter halted the response (e.g. an OpenAI
    /// Responses `incomplete_details.reason == "content_filter"`).
    ContentFilter,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: u32,
    pub output_tokens: u32,
    /// Reasoning tokens spent this turn, when the provider reports them
    /// (`output_tokens_details.reasoning_tokens` on Responses,
    /// `completion_tokens_details.reasoning_tokens` on chat surfaces).
    /// `None` when absent — never a fabricated zero.
    #[serde(default)]
    pub reasoning_tokens: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StreamEvent {
    Connected,
    /// Provider-specific progress label shown as a subtitle in the UI.
    ProviderStatus { label: String },
    /// A new text content block has started. Creates a new block in the DB.
    TextBlockStart,
    TextDelta { text: String },
    /// Complete final text — replaces (not appends) the message content in the DB.
    /// Used for data integrity after streaming is done and the user can already type.
    TextFinal { text: String },
    /// A new thinking content block has started.
    ThinkingStart,
    ThinkingDelta { text: String },
    /// Display-only reasoning summary text — the lossy summary channel some
    /// providers stream INSTEAD of verbatim reasoning (OpenAI Responses
    /// `reasoning_summary_text`). Accumulates on the same streaming thinking
    /// block as ThinkingDelta, in its own `summary` field; it never enters
    /// projection — replay rides the opaque continuity payload exclusively.
    ThinkingSummaryDelta { text: String },
    /// The thinking block finalized. `opaque` carries the provider-native
    /// continuity payload captured from the stream (§8.4 item 3) — persisted
    /// in the same finalization insert as the block, replayed verbatim on the
    /// next turn. `None` for vendors without one.
    ThinkingEnd { opaque: Option<OpaquePayload> },
    ToolUseStart { id: String, name: String },
    ToolUseInputDelta { json: String },
    ToolUseEnd,
    MessageEnd { usage: Usage, stop_reason: StopReason },
    /// Final content from the `assistant` event — structured per-block content
    /// for data integrity persist of all block types (thinking + text).
    ContentFinal { blocks: Vec<FinalContentBlock> },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FinalContentBlock {
    Text { text: String },
    Thinking { text: String },
    /// Thinking plus its opaque continuity payload (§8.4 item 4). In practice
    /// `opaque` is always `None` on this path — `ContentFinal` is emitted only
    /// by Claude Code, which is not an echo vendor; the variant exists for
    /// type symmetry with the primary `ThinkingEnd { opaque }` capture path.
    Reasoning {
        text: String,
        opaque: Option<OpaquePayload>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelInfo {
    pub id: String,
    pub name: String,
    pub vendor: String,
    /// Reasoning levels this model accepts, extracted from its provider's
    /// model definition during listing. Empty = no reasoning control.
    /// Transport-only — never persisted (it's live, version-dependent data).
    #[serde(default, skip_serializing_if = "ReasoningCapability::is_empty")]
    pub reasoning: ReasoningCapability,
}

/// The canonical, closed vocabulary of reasoning-effort levels. This is the
/// single source of truth: providers advertise the subset they support and
/// translate each variant into their own API parameter via exhaustive match,
/// so a newly added level can't be silently dropped. Serializes to its lower-
/// case key (`"xhigh"`) for SQLite, IPC, and the frontend picker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReasoningLevel {
    Off,
    Auto,
    Minimal,
    Low,
    Medium,
    High,
    XHigh,
    Max,
}

impl ReasoningLevel {
    /// Human label shown in the picker.
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Auto => "Auto",
            Self::Minimal => "Minimal",
            Self::Low => "Low",
            Self::Medium => "Medium",
            Self::High => "High",
            Self::XHigh => "Extra high",
            Self::Max => "Max",
        }
    }

    /// Optional one-line hint shown under the label.
    pub fn hint(self) -> Option<&'static str> {
        match self {
            Self::Auto => Some("Model decides"),
            _ => None,
        }
    }

    /// Stable key for the SQLite/IPC string boundary (matches serde).
    pub fn as_key(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Auto => "auto",
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::XHigh => "xhigh",
            Self::Max => "max",
        }
    }

    /// Parse a stored key; unknown keys yield None (treated as "defer").
    pub fn from_key(key: &str) -> Option<Self> {
        Some(match key {
            "off" => Self::Off,
            "auto" => Self::Auto,
            "minimal" => Self::Minimal,
            "low" => Self::Low,
            "medium" => Self::Medium,
            "high" => Self::High,
            "xhigh" => Self::XHigh,
            "max" => Self::Max,
            _ => return None,
        })
    }
}

/// What reasoning a model supports, as reported by its provider module.
/// Empty `levels` means the model exposes no reasoning control. Serializes to
/// the picker as `{ levels: [{key,label,hint}], default }` — the levels are
/// enriched from the enum's `label`/`hint` so the frontend stays display-only.
#[derive(Debug, Clone, Default)]
pub struct ReasoningCapability {
    pub levels: Vec<ReasoningLevel>,
    pub default: Option<ReasoningLevel>,
}

impl ReasoningCapability {
    /// Build from an ordered list of supported levels (no explicit default).
    pub fn new(levels: Vec<ReasoningLevel>) -> Self {
        Self { levels, default: None }
    }

    /// True when the model exposes no reasoning control.
    pub fn is_empty(&self) -> bool {
        self.levels.is_empty()
    }
}

impl Serialize for ReasoningCapability {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;

        #[derive(Serialize)]
        struct WireLevel {
            key: ReasoningLevel,
            label: &'static str,
            #[serde(skip_serializing_if = "Option::is_none")]
            hint: Option<&'static str>,
        }

        let levels: Vec<WireLevel> = self
            .levels
            .iter()
            .map(|&l| WireLevel { key: l, label: l.label(), hint: l.hint() })
            .collect();

        let mut s = serializer.serialize_struct("ReasoningCapability", 2)?;
        s.serialize_field("levels", &levels)?;
        s.serialize_field("default", &self.default)?;
        s.end()
    }
}

impl<'de> Deserialize<'de> for ReasoningCapability {
    fn deserialize<D: serde::Deserializer<'de>>(_: D) -> Result<Self, D::Error> {
        // Capability is backend-derived and never sent from the frontend;
        // deserialization only needs to satisfy the derive on container types.
        Ok(Self::default())
    }
}

// ─── Provider channel types ─────────────────────────────────────────────────

/// How the caller selects which model the provider should use.
#[derive(Debug, Clone)]
pub enum ModelSelector {
    /// Use this specific model by ID.
    Specific(String),
    /// Use the provider's lightweight/cheapest model. The provider resolves
    /// this internally (e.g., Haiku for Anthropic, GPT-5 Nano for OpenAI).
    Lightweight,
}

/// Request sent to a bound provider through the channel.
#[derive(Debug)]
pub enum ProviderRequest {
    /// Begin streaming a response for the given block context.
    Stream {
        blocks: Vec<crate::chat::Block>,
        model: ModelSelector,
        tools: Vec<ToolDefinition>,
        /// Selected reasoning level, or None to defer to the provider's own
        /// default. The provider translates it to its API param.
        reasoning: Option<ReasoningLevel>,
    },
    /// Cancel the active stream.
    Interrupt,
}

/// Response received from a bound provider through the channel.
#[derive(Debug)]
pub enum ProviderResponse {
    /// A streaming event from the provider.
    Event(StreamEvent),
    /// A recoverable mid-stream drop occurred and the provider is about to
    /// re-open the *same* turn from the last committed message (restart-clean).
    /// Ingestion must discard the turn's uncommitted streaming blocks and reset
    /// its block trackers so the regenerated stream starts from a clean slate.
    /// This is NOT a stream close — no `Done` accompanies it.
    Restart,
    /// Provider-side error.
    Error(String),
    /// The stream has fully closed — the provider has nothing more to say.
    Done,
}

pub type ProviderTx = tokio::sync::mpsc::UnboundedSender<ProviderRequest>;
pub type ProviderRx = tokio::sync::mpsc::UnboundedReceiver<ProviderResponse>;

#[cfg(test)]
mod recoverable_tests {
    use super::*;

    /// Transport drops and idle stalls are recoverable — a reconnect can fix
    /// them; everything that represents a server response, bad input, or
    /// missing config is terminal.
    #[test]
    fn classifies_recoverable_vs_terminal() {
        // Recoverable: mid-stream transport failures.
        assert!(LlmError::Stream("error decoding response body".into()).is_recoverable());
        assert!(LlmError::StreamIdle(90).is_recoverable());

        // Terminal: a real server response or unrecoverable local condition.
        assert!(!LlmError::Api { status: 400, message: "bad".into() }.is_recoverable());
        assert!(!LlmError::Api { status: 500, message: "boom".into() }.is_recoverable());
        assert!(!LlmError::RateLimited { retry_after_secs: Some(5) }.is_recoverable());
        assert!(!LlmError::MissingKey("openai".into()).is_recoverable());
        assert!(!LlmError::Config("nope".into()).is_recoverable());

        let json_err = serde_json::from_str::<Value>("{ not json").unwrap_err();
        assert!(!LlmError::Json(json_err).is_recoverable());
    }

    /// A real transport failure (connect refused) carries no HTTP status, so the
    /// `Http` arm classifies it as recoverable. The status-bearing case (a server
    /// response) cannot be constructed without a live HTTP exchange — `reqwest`
    /// exposes no public constructor — so it is exercised by the bind-loop tests
    /// against `Api`, which is how status-bearing responses actually surface.
    #[tokio::test]
    async fn http_transport_error_is_recoverable() {
        // 127.0.0.1:1 has no listener → a connect error with no HTTP status.
        let err = reqwest::Client::new()
            .get("http://127.0.0.1:1")
            .send()
            .await
            .unwrap_err();
        assert!(err.status().is_none());
        assert!(LlmError::Http(err).is_recoverable());
    }
}

// ──────────────────────────────────────────────────────────────────────────────

#[derive(Debug, thiserror::Error)]
pub enum LlmError {
    #[error("http error: {0}")]
    Http(#[from] reqwest::Error),

    #[error("api error {status}: {message}")]
    Api { status: u16, message: String },

    #[error("rate limited")]
    RateLimited { retry_after_secs: Option<u64> },

    #[error("json parse error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("stream error: {0}")]
    Stream(String),

    /// The stream produced no bytes within the idle window — the connection
    /// went half-open. Recoverable: a reconnect re-opens the same turn.
    #[error("stream idle: no data for {0}s")]
    StreamIdle(u64),

    #[error("missing api key for provider: {0}")]
    MissingKey(String),

    #[error("config error: {0}")]
    Config(String),
}

impl LlmError {
    /// Whether this error is a recoverable mid-stream transport failure that a
    /// reconnect (restart-clean) can plausibly fix, versus a terminal error
    /// where retrying would only repeat the same failure.
    ///
    /// Recoverable: dropped/half-open connections (`Stream`), an idle stall
    /// (`StreamIdle`), and transport-level `reqwest` failures (connect/read
    /// timeout, reset, EOF) that are *not* a non-success HTTP status. Terminal:
    /// API errors (4xx/5xx with a body), parse failures, missing credentials,
    /// and config errors — none of which a retry would resolve.
    ///
    /// `RateLimited` is deliberately *not* recoverable here: it is handled by
    /// the stream-open retry loop with `Retry-After` backoff, not by the
    /// mid-stream reconnect path.
    pub fn is_recoverable(&self) -> bool {
        match self {
            LlmError::Stream(_) | LlmError::StreamIdle(_) => true,
            // A `reqwest::Error` carrying an HTTP status is a server-side
            // response, not a transport drop — treat it as terminal. Anything
            // else (timeout, connect, body-decode) is a transport failure.
            LlmError::Http(e) => e.status().is_none(),
            LlmError::Api { .. }
            | LlmError::RateLimited { .. }
            | LlmError::Json(_)
            | LlmError::MissingKey(_)
            | LlmError::Config(_) => false,
        }
    }
}
