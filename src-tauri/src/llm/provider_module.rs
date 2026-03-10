use std::future::Future;
use std::pin::Pin;

use serde_json::Value;

use crate::store::StoreError;

use crate::search::SearchProvider;

use super::types::{EventStream, LlmError, ModelInfo, ToolDefinition};

/// Provider-specific context passed to stream operations.
/// The caller reads config + session state from the DB and packs it here.
pub struct StreamContext {
    pub config: Value,
    pub conversation_id: i64,
    pub blocks: Vec<crate::chat::Block>,
    pub model: String,
    pub tools: Vec<ToolDefinition>,
}

/// Result from a stream operation — carries the event stream plus any
/// provider-side state that the caller should persist (e.g., new session ID).
pub struct StreamOutput {
    pub events: EventStream,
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

/// A self-contained provider module that owns its domain store, config schema,
/// and LLM interaction logic. Each provider type (Anthropic, OpenAI,
/// OpenRouter, Claude Code) implements this trait.
///
/// Design principles:
/// - Each provider owns a domain-specific store (e.g., `ClaudeCodeStore`)
/// - All DB access is async through domain store channels — no `&Connection`
/// - Object-safe via boxed futures
pub trait ProviderModule: Send + Sync {
    // --- Identity ---

    fn type_id(&self) -> &'static str;
    fn display_name(&self) -> &'static str;
    fn description(&self) -> &'static str;

    // --- Instance CRUD ---

    /// Read provider-specific config for an instance.
    fn get_config(&self, provider_id: String) -> BoxFuture<'_, Result<Option<Value>, StoreError>>;

    /// Write provider-specific config for an instance (upsert).
    fn save_config(
        &self,
        provider_id: String,
        config: Value,
    ) -> BoxFuture<'_, Result<(), StoreError>>;

    /// Remove provider-specific config for an instance.
    fn delete_config(&self, provider_id: String) -> BoxFuture<'_, Result<(), StoreError>>;

    // --- LLM operations ---

    /// Open a streaming connection to the LLM. The caller packs all needed
    /// data into `StreamContext`; the provider doesn't touch the DB here.
    fn stream(&self, ctx: StreamContext) -> BoxFuture<'_, Result<StreamOutput, LlmError>>;

    /// List available models for this provider instance.
    fn list_models(&self, config: Value) -> BoxFuture<'_, Result<Vec<ModelInfo>, LlmError>>;

    // --- Title derivation ---

    /// The cheapest/fastest model available for lightweight tasks (e.g., title
    /// generation). Returns `None` if the provider cannot provide a cheap model.
    fn cheapest_model(&self) -> Option<&'static str> {
        None
    }

    // --- Display ---

    /// Short subtitle shown in the provider list (e.g., masked API key, CLI path).
    fn summary(&self, provider_id: String) -> BoxFuture<'_, Result<Option<String>, StoreError>>;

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
    fn startup_init(&self, config: Value) -> BoxFuture<'_, Result<Value, LlmError>> {
        Box::pin(async move { Ok(config) })
    }

    // --- Interrupt (optional) ---

    /// Whether this provider supports graceful interrupt of a running stream.
    fn supports_interrupt(&self) -> bool {
        false
    }

    /// Signal a running stream to stop gracefully.
    fn interrupt(&self, conversation_id: i64) -> BoxFuture<'_, Result<(), LlmError>> {
        let _ = conversation_id;
        Box::pin(async { Ok(()) })
    }

    // --- Search (optional) ---

    /// Return a search provider backed by this provider instance, if the
    /// instance supports web search. Called with the instance's provider_id
    /// and current config so the provider can construct the search adapter.
    fn search_provider(
        &self,
        _provider_id: &str,
        _config: &serde_json::Value,
    ) -> Option<std::sync::Arc<dyn SearchProvider>> {
        None
    }
}
