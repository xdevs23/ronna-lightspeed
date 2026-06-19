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
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: u32,
    pub output_tokens: u32,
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
    ThinkingEnd,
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
    /// Provider-side error.
    Error(String),
    /// The stream has fully closed — the provider has nothing more to say.
    Done,
}

pub type ProviderTx = tokio::sync::mpsc::UnboundedSender<ProviderRequest>;
pub type ProviderRx = tokio::sync::mpsc::UnboundedReceiver<ProviderResponse>;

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

    #[error("missing api key for provider: {0}")]
    MissingKey(String),

    #[error("config error: {0}")]
    Config(String),
}
