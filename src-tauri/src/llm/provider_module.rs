use std::future::Future;
use std::pin::Pin;

use rusqlite::Connection;
use serde_json::Value;

use crate::store::StoreError;

use super::types::{EventStream, LlmError, Message, ModelInfo};

/// Provider-specific context passed to stream operations.
/// The caller reads config + session state from the DB and packs it here.
pub struct StreamContext {
    pub config: Value,
    pub conversation_id: i64,
    pub messages: Vec<Message>,
    pub model: String,
    pub session_id: Option<String>,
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
        progress: Box<dyn Fn(String) + Send>,
    ) -> BoxFuture<'_, Result<Value, LlmError>> {
        let _ = progress;
        Box::pin(async move { Ok(config) })
    }
}
