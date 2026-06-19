use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use futures::StreamExt;
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use tracing::warn;

use crate::store::StoreError;

use crate::search::SearchProvider;

use super::types::{
    EventStream, LlmError, ModelInfo, ModelSelector, ProviderRequest, ProviderResponse, ProviderRx,
    ProviderTx, ReasoningLevel, StreamEvent, ToolDefinition,
};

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

    /// Bind a provider channel for streaming communication.
    ///
    /// Returns a channel pair: the caller sends [`ProviderRequest`]s (stream,
    /// interrupt) and reads [`ProviderResponse`]s (events, errors, done).
    /// The provider spawns whatever it needs internally — for HTTP providers,
    /// a request loop; for Claude Code, a subprocess actor.
    ///
    /// The channel is scoped to one conversation. Dropping the sender tears
    /// down the provider's internal tasks. `conversation_id` is used by
    /// providers that maintain per-conversation state (e.g., CC subprocess
    /// sessions); HTTP providers ignore it. `provider_id` is used for
    /// persisting refreshed credentials (e.g., OAuth token rotation).
    fn bind(&self, conversation_id: i64, provider_id: String, config: Value) -> (ProviderTx, ProviderRx);

    /// Open a streaming connection to the LLM. The caller packs all needed
    /// data into `StreamContext`; the provider doesn't touch the DB here.
    ///
    /// **Legacy** — being replaced by `bind()`. Kept temporarily while
    /// callers are migrated.
    fn stream(&self, ctx: StreamContext) -> BoxFuture<'_, Result<StreamOutput, LlmError>>;

    /// List available models for this provider instance. Each `ModelInfo`
    /// carries its reasoning capability, extracted from the provider's own
    /// model definition during this listing pass (no second fetch).
    fn list_models(&self, config: Value) -> BoxFuture<'_, Result<Vec<ModelInfo>, LlmError>>;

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


    // --- Auth (optional) ---

    /// Start an OAuth-style device flow. Returns auth metadata (verification
    /// URI, user code, etc.) that the frontend displays to the user.
    fn auth_start(&self, _config: Value) -> BoxFuture<'_, Result<Value, LlmError>> {
        Box::pin(async { Err(LlmError::Config("auth not supported".into())) })
    }

    /// Poll the auth provider for tokens after the user has approved the
    /// device code. Returns updated config with tokens.
    fn auth_poll(&self, _config: Value, _poll_data: Value) -> BoxFuture<'_, Result<Value, LlmError>> {
        Box::pin(async { Err(LlmError::Config("auth not supported".into())) })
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

    // --- Model selector action (optional) ---

    /// Return the action to display in the model selector when this provider
    /// instance is in an error state. `None` means no action button.
    fn model_selector_action(
        &self,
        _provider_id: String,
    ) -> BoxFuture<'_, Result<Option<ModelSelectorAction>, LlmError>> {
        Box::pin(async { Ok(None) })
    }

    /// Called when the user clicks the model selector action button.
    /// Returns provider-specific data (e.g. auth metadata) or null.
    fn on_model_selector_action_clicked(
        &self,
        _provider_id: String,
    ) -> BoxFuture<'_, Result<Option<Value>, LlmError>> {
        Box::pin(async { Ok(None) })
    }
}

/// Action configuration for the model selector error state.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ModelSelectorAction {
    pub label: String,
    pub disabled: bool,
    pub loading: bool,
}

// ─── bind() helpers for HTTP-based providers ────────────────────────────────

/// Pump events from an EventStream into a ProviderResponse channel,
/// respecting cancellation. Sends `Done` when the stream ends.
pub(crate) async fn pump_stream(
    mut events: EventStream,
    tx: tokio::sync::mpsc::UnboundedSender<ProviderResponse>,
    cancel: CancellationToken,
) {
    loop {
        tokio::select! {
            _ = cancel.cancelled() => break,
            event = events.next() => match event {
                Some(Ok(e)) => {
                    if tx.send(ProviderResponse::Event(e)).is_err() {
                        return; // receiver dropped — no Done needed
                    }
                }
                Some(Err(e)) => {
                    let _ = tx.send(ProviderResponse::Error(e.to_string()));
                    break;
                }
                None => break,
            },
        }
    }
    let _ = tx.send(ProviderResponse::Done);
}

/// Run the bind loop for an HTTP-based provider.
///
/// Waits for `ProviderRequest::Stream`, calls `open_stream` to create the
/// event stream, then pumps it. `ProviderRequest::Interrupt` cancels the
/// active stream. The loop exits when the request channel is dropped.
pub(crate) async fn run_http_bind_loop<F, Fut>(
    mut req_rx: tokio::sync::mpsc::UnboundedReceiver<ProviderRequest>,
    resp_tx: tokio::sync::mpsc::UnboundedSender<ProviderResponse>,
    open_stream: F,
)
where
    F: Fn(Vec<crate::chat::Block>, ModelSelector, Vec<ToolDefinition>, Option<ReasoningLevel>) -> Fut + Send + 'static,
    Fut: Future<Output = Result<EventStream, LlmError>> + Send + 'static,
{
    let mut active: Option<CancellationToken> = None;

    while let Some(req) = req_rx.recv().await {
        match req {
            ProviderRequest::Stream { blocks, model, tools, reasoning } => {
                if let Some(token) = active.take() {
                    token.cancel();
                }

                let token = CancellationToken::new();
                active = Some(token.clone());

                // Retry loop for rate-limited requests.
                const MAX_RETRIES: u32 = 5;
                const MIN_BACKOFF_SECS: u64 = 2;
                const MAX_BACKOFF_SECS: u64 = 300; // 5 minutes
                let mut attempt = 0;
                let mut backoff_secs = MIN_BACKOFF_SECS;

                let result = loop {
                    attempt += 1;
                    match open_stream(blocks.clone(), model.clone(), tools.clone(), reasoning.clone()).await {
                        Ok(events) => break Ok(events),
                        Err(LlmError::RateLimited { retry_after_secs }) => {
                            if attempt > MAX_RETRIES {
                                warn!(
                                    attempts = MAX_RETRIES,
                                    "rate limited, giving up after max retries"
                                );
                                break Err(LlmError::RateLimited { retry_after_secs });
                            }

                            // Respect the provider's Retry-After header when present,
                            // otherwise fall back to exponential backoff.
                            let wait = retry_after_secs.unwrap_or(backoff_secs);

                            let _ = resp_tx.send(ProviderResponse::Event(
                                StreamEvent::ProviderStatus {
                                    label: format!("Rate limited, retrying in {}s…", wait),
                                },
                            ));

                            tokio::select! {
                                _ = token.cancelled() => break Err(LlmError::Config("interrupted".into())),
                                _ = tokio::time::sleep(Duration::from_secs(wait)) => {},
                            }

                            backoff_secs = (backoff_secs * 2).min(MAX_BACKOFF_SECS);
                        }
                        Err(other) => break Err(other),
                    }
                };

                match result {
                    Ok(events) => {
                        tokio::spawn(pump_stream(events, resp_tx.clone(), token));
                    }
                    Err(e) => {
                        let _ = resp_tx.send(ProviderResponse::Error(e.to_string()));
                        let _ = resp_tx.send(ProviderResponse::Done);
                    }
                }
            }
            ProviderRequest::Interrupt => {
                if let Some(token) = active.take() {
                    token.cancel();
                }
            }
        }
    }
}
