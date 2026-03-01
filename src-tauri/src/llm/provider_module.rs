use std::future::Future;
use std::pin::Pin;

use rusqlite::Connection;
use serde_json::Value;

use crate::chat::Block;
use crate::store::StoreError;

use super::render;
use super::types::{EventStream, LlmError, Message, MessageContent, ModelInfo, ToolDefinition};

/// Provider-specific context passed to stream operations.
/// The caller reads config + session state from the DB and packs it here.
pub struct StreamContext {
    pub config: Value,
    pub conversation_id: i64,
    pub messages: Vec<Message>,
    pub model: String,
    pub session_id: Option<String>,
    pub tools: Vec<ToolDefinition>,
}

/// Result from a stream operation — carries the event stream plus any
/// provider-side state that the caller should persist (e.g., new session ID).
pub struct StreamOutput {
    pub events: EventStream,
    pub session_id: Option<String>,
}

type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Mask a secret for display (e.g., "sk-ant-a…wxyz").
pub fn mask_secret(s: &str) -> String {
    if s.len() <= 12 {
        "\u{2022}".repeat(s.len().min(8))
    } else {
        format!("{}…{}", &s[..8], &s[s.len() - 4..])
    }
}

/// A self-contained provider module that owns its storage, config schema,
/// and LLM interaction logic. Each provider type (Anthropic, OpenAI,
/// OpenRouter, Claude Code) implements this trait.
///
/// Design principles:
/// - Sync methods receive `&Connection` (caller holds the MutexGuard briefly)
/// - Async methods receive owned data (no DB reference across await points)
/// - Object-safe via boxed futures
pub trait ProviderModule: Send + Sync {
    // --- Identity ---

    fn type_id(&self) -> &'static str;
    fn display_name(&self) -> &'static str;
    fn description(&self) -> &'static str;

    // --- Storage lifecycle ---

    /// Called once on app startup. Provider creates its own config tables.
    fn initialize_storage(&self, conn: &Connection) -> Result<(), StoreError>;

    // --- Instance CRUD ---

    /// Read provider-specific config for an instance.
    fn get_config(&self, conn: &Connection, provider_id: &str) -> Result<Value, StoreError>;

    /// Write provider-specific config for an instance (upsert).
    fn save_config(
        &self,
        conn: &Connection,
        provider_id: &str,
        config: Value,
    ) -> Result<(), StoreError>;

    /// Remove provider-specific config for an instance.
    fn delete_config(&self, conn: &Connection, provider_id: &str) -> Result<(), StoreError>;

    // --- LLM operations ---

    /// Open a streaming connection to the LLM. The caller packs all needed
    /// data into `StreamContext`; the provider doesn't touch the DB here.
    fn stream(&self, ctx: StreamContext) -> BoxFuture<'_, Result<StreamOutput, LlmError>>;

    /// List available models for this provider instance.
    fn list_models(&self, config: Value) -> BoxFuture<'_, Result<Vec<ModelInfo>, LlmError>>;

    // --- Block rendering ---

    /// Convert a message's blocks into the provider's wire content format.
    ///
    /// The default implementation renders all blocks to markdown text using
    /// the default renderers in `llm::render`. Providers with native support
    /// for specific block types (citations, tool use, image attachments)
    /// override this to produce richer `MessageContent::Parts` representations.
    fn render_message(&self, blocks: &[Block]) -> MessageContent {
        render::render_blocks_to_text(blocks)
    }

    // --- Title derivation ---

    /// The cheapest/fastest model available for lightweight tasks (e.g., title
    /// generation). Returns `None` if the provider cannot provide a cheap model.
    fn cheapest_model(&self) -> Option<&'static str> {
        None
    }

    // --- Display ---

    /// Short subtitle shown in the provider list (e.g., masked API key, CLI path).
    fn summary(&self, conn: &Connection, provider_id: &str) -> Result<Option<String>, StoreError> {
        let _ = (conn, provider_id);
        Ok(None)
    }

    // --- Environment probe (optional) ---

    /// Detect what's available on this system for this provider type.
    /// Runs before any instance exists — no DB access needed.
    fn probe(&self) -> BoxFuture<'_, Result<Value, LlmError>> {
        Box::pin(async { Ok(serde_json::json!({})) })
    }

    // --- Preflight (optional) ---

    /// Async initialization with progress reporting (e.g., `nix build`).
    /// Returns the (potentially updated) config to persist.
    fn preflight(
        &self,
        config: Value,
        progress: Box<dyn Fn(String) + Send + Sync>,
    ) -> BoxFuture<'_, Result<Value, LlmError>> {
        let _ = progress;
        Box::pin(async move { Ok(config) })
    }

    // --- Startup init (optional) ---

    /// Called once at app startup for each existing provider instance.
    /// Providers that need async initialization (e.g., `nix build` to resolve
    /// a fresh binary) override this. Returns the (potentially updated) config.
    /// On failure the caller keeps the existing config — implementations should
    /// log warnings internally rather than returning hard errors.
    fn startup_init(&self, config: Value) -> BoxFuture<'_, Result<Value, LlmError>> {
        Box::pin(async move { Ok(config) })
    }

    // --- Interrupt (optional) ---

    /// Whether this provider supports graceful interrupt of a running stream.
    /// When true, the frontend shows a stop button and `interrupt()` sends
    /// a provider-specific signal (e.g., CC stdin control_cancel_request).
    /// The stream is expected to wind down naturally after the signal.
    fn supports_interrupt(&self) -> bool {
        false
    }

    /// Signal a running stream to stop gracefully. The provider sends whatever
    /// protocol-specific message is needed; the stream should end on its own
    /// after receiving the signal. The caller must NOT hard-abort the task —
    /// wait for the stream to terminate naturally.
    fn interrupt(&self, conversation_id: i64) -> BoxFuture<'_, Result<(), LlmError>> {
        let _ = conversation_id;
        Box::pin(async { Ok(()) })
    }
}
