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

/// Mask a secret for display (e.g., "sk-ant-a…wxyz"). Char-counted, never
/// byte-sliced — a pasted secret is arbitrary user input, and a byte index
/// landing inside a multi-byte char panics.
pub fn mask_secret(s: &str) -> String {
    let char_count = s.chars().count();
    if char_count <= 12 {
        "\u{2022}".repeat(char_count.min(8))
    } else {
        let head: String = s.chars().take(8).collect();
        let tail: String = s.chars().skip(char_count - 4).collect();
        format!("{head}…{tail}")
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

/// Application-level idle window for a streaming connection. If no event
/// arrives within this span the stream is treated as stalled (half-open) and
/// the turn is reconnected. Generous enough for legitimate reasoning pauses,
/// far tighter than the multi-minute hang a bare half-open socket produces.
/// This is the primary, typed detector; it derives from the single source of
/// truth (`http::STREAM_READ_TIMEOUT`, the transport-level backstop) so the two
/// can never drift apart.
pub(crate) const STREAM_IDLE: Duration = crate::http::STREAM_READ_TIMEOUT;

/// How a single pumped stream concluded, reported back to the bind loop so it
/// can decide between finishing, reconnecting, falling back, or tearing down.
enum PumpOutcome {
    /// The stream finished cleanly (`None`); the bind loop must close the
    /// channel with `Done`.
    Finished,
    /// A terminal (non-recoverable) error. NOT yet sent to the channel — the
    /// cycle decides whether it earns the §8.5 payload-omitting fallback
    /// before surfacing it.
    Terminal(LlmError),
    /// A recoverable mid-stream drop (transport error or idle stall). No
    /// terminal error or `Done` was sent — the bind loop should restart-clean
    /// and re-open the same turn.
    Recoverable(LlmError),
    /// The active turn was cancelled (interrupt / superseded). The channel was
    /// left untouched — no `Done` (a new turn or teardown follows).
    Cancelled,
}

/// A successfully opened turn stream plus whether the built request actually
/// carried replayed reasoning payloads. Only a payload-carrying attempt earns
/// the §8.5 one-shot payload-omitting fallback on a terminal API error.
pub(crate) struct OpenedTurn {
    pub events: EventStream,
    pub carried_payloads: bool,
}

/// Pump events from an EventStream into a ProviderResponse channel until the
/// stream ends, a terminal error occurs, the idle watchdog trips, or the turn
/// is cancelled.
///
/// Each event await is wrapped in `tokio::time::timeout(STREAM_IDLE)` so a
/// half-open connection that stops delivering bytes is detected even when the
/// transport never surfaces an error — every HTTP provider that pumps through
/// here inherits the watchdog with no per-provider code.
///
/// Returns a [`PumpOutcome`]; it never sends `Done` itself (the bind loop owns
/// stream-close semantics so a reconnect is not mistaken for completion).
async fn pump_stream(
    events: &mut EventStream,
    tx: &tokio::sync::mpsc::UnboundedSender<ProviderResponse>,
    cancel: &CancellationToken,
) -> PumpOutcome {
    loop {
        tokio::select! {
            _ = cancel.cancelled() => return PumpOutcome::Cancelled,
            next = tokio::time::timeout(STREAM_IDLE, events.next()) => match next {
                // No event within the idle window — recoverable stall.
                Err(_elapsed) => {
                    warn!(idle_secs = STREAM_IDLE.as_secs(), "stream idle — reconnecting");
                    return PumpOutcome::Recoverable(LlmError::StreamIdle(STREAM_IDLE.as_secs()));
                }
                Ok(Some(Ok(e))) => {
                    if tx.send(ProviderResponse::Event(e)).is_err() {
                        return PumpOutcome::Cancelled; // receiver dropped
                    }
                }
                Ok(Some(Err(e))) => {
                    if e.is_recoverable() {
                        warn!(error = %e, "recoverable mid-stream error — reconnecting");
                        return PumpOutcome::Recoverable(e);
                    }
                    // Terminal: hand the error back — the cycle owns whether
                    // it surfaces or triggers the §8.5 fallback first.
                    return PumpOutcome::Terminal(e);
                }
                Ok(None) => return PumpOutcome::Finished,
            },
        }
    }
}

/// Run the bind loop for an HTTP-based provider whose requests never carry
/// replayed reasoning payloads (e.g. Kimi's text-only echo). The
/// `include_reasoning_payloads` knob is inert and the §8.5 fallback never
/// fires (no payloads are ever reported). Delegates to
/// [`run_http_bind_loop_with_replay`].
pub(crate) async fn run_http_bind_loop<F, Fut>(
    req_rx: tokio::sync::mpsc::UnboundedReceiver<ProviderRequest>,
    resp_tx: tokio::sync::mpsc::UnboundedSender<ProviderResponse>,
    open_stream: F,
)
where
    F: Fn(Vec<crate::chat::Block>, ModelSelector, Vec<ToolDefinition>, Option<ReasoningLevel>) -> Fut
        + Send
        + Sync
        + 'static,
    Fut: Future<Output = Result<EventStream, LlmError>> + Send + 'static,
{
    run_http_bind_loop_with_replay(
        req_rx,
        resp_tx,
        move |blocks, model, tools, reasoning, _include_reasoning_payloads| {
            let events = open_stream(blocks, model, tools, reasoning);
            async move { Ok(OpenedTurn { events: events.await?, carried_payloads: false }) }
        },
    )
    .await
}

/// Run the bind loop for an HTTP-based provider that replays stored reasoning
/// payloads (§8.5).
///
/// Waits for `ProviderRequest::Stream`, calls `open_stream` to create the
/// event stream, then pumps it. `ProviderRequest::Interrupt` cancels the
/// active stream. The loop exits when the request channel is dropped.
///
/// `open_stream`'s final argument is the `include_reasoning_payloads` knob
/// (§8.5): `true` on the first attempt; the cycle re-opens exactly once with
/// `false` when a payload-carrying attempt dies on a terminal API error. The
/// returned [`OpenedTurn`] reports whether the built request actually carried
/// payloads — no payloads, no fallback.
pub(crate) async fn run_http_bind_loop_with_replay<F, Fut>(
    mut req_rx: tokio::sync::mpsc::UnboundedReceiver<ProviderRequest>,
    resp_tx: tokio::sync::mpsc::UnboundedSender<ProviderResponse>,
    open_stream: F,
)
where
    F: Fn(Vec<crate::chat::Block>, ModelSelector, Vec<ToolDefinition>, Option<ReasoningLevel>, bool) -> Fut
        + Send
        + Sync
        + 'static,
    Fut: Future<Output = Result<OpenedTurn, LlmError>> + Send + 'static,
{
    let open_stream = std::sync::Arc::new(open_stream);
    let mut active: Option<CancellationToken> = None;

    while let Some(req) = req_rx.recv().await {
        match req {
            ProviderRequest::Stream { blocks, model, tools, reasoning } => {
                if let Some(token) = active.take() {
                    token.cancel();
                }

                let token = CancellationToken::new();
                active = Some(token.clone());

                // The full open → pump → reconnect cycle runs in its own task so
                // the loop stays responsive to a follow-up Stream/Interrupt that
                // would cancel it via `token`.
                tokio::spawn(run_stream_cycle(
                    open_stream.clone(),
                    resp_tx.clone(),
                    token,
                    blocks,
                    model,
                    tools,
                    reasoning,
                ));
            }
            ProviderRequest::Interrupt => {
                if let Some(token) = active.take() {
                    token.cancel();
                }
            }
        }
    }
}

// Bounded backoff shared by both retry paths: rate-limited stream-open and
// recoverable mid-stream reconnect.
const MAX_RETRIES: u32 = 5;
const MIN_BACKOFF_SECS: u64 = 2;
const MAX_BACKOFF_SECS: u64 = 300; // 5 minutes

/// Drive one turn end-to-end: open the stream (retrying rate limits), pump it,
/// and on a recoverable mid-stream drop restart-clean and re-open the SAME
/// turn — bounded by [`MAX_RETRIES`], cancellable via `token`.
///
/// State machine (`Done` is sent only on the final two terminal states):
/// ```text
///   Opening ──Ok──▶ Pumping ──Finished──▶ Done
///      │ │              │
///      │ │              ├─Recoverable──▶ Reconnecting ──(< MAX)──▶ Opening
///      │ │              │                     └─(= MAX)──▶ Error ─▶ Done
///      │ │              └─Terminal(Api, payloads carried, first time)
///      │ │                     └──▶ §8.5 fallback: Restart ─▶ Opening (payloads OFF)
///      │ │                └─Terminal(otherwise)──▶ Error ─▶ Done
///      │ └─RateLimited(< MAX)──▶ (backoff) ─▶ Opening
///      │ └─RateLimited(= MAX)/other Err──▶ Error ─▶ Done
///      └─Cancelled (any state) ──▶ (silent: no Done — a new turn/teardown follows)
/// ```
/// `Restart` (discard uncommitted streaming blocks) is emitted to ingestion at
/// the Pumping→Reconnecting edge and at the §8.5 fallback edge, BEFORE the
/// re-open, so the regenerated stream writes onto a clean slate. A reconnect
/// never emits `Done` (the stream is not closed); only the terminal
/// Error/Finished states do.
///
/// The §8.5 fallback is a deliberate ONE-SHOT request-shape retry, distinct
/// from transport reconnects: a terminal `LlmError::Api` from an attempt whose
/// build reported replayed reasoning payloads re-opens exactly once with the
/// payloads omitted (degraded continuity — the reasoning text still renders,
/// §7). An attempt that carried no payloads surfaces the error directly.
async fn run_stream_cycle<F, Fut>(
    open_stream: std::sync::Arc<F>,
    resp_tx: tokio::sync::mpsc::UnboundedSender<ProviderResponse>,
    token: CancellationToken,
    blocks: Vec<crate::chat::Block>,
    model: ModelSelector,
    tools: Vec<ToolDefinition>,
    reasoning: Option<ReasoningLevel>,
) where
    F: Fn(Vec<crate::chat::Block>, ModelSelector, Vec<ToolDefinition>, Option<ReasoningLevel>, bool) -> Fut
        + Send
        + Sync,
    Fut: Future<Output = Result<OpenedTurn, LlmError>> + Send,
{
    // Counts recoverable mid-stream reconnects across the whole turn.
    let mut reconnects = 0u32;
    let mut reconnect_backoff = MIN_BACKOFF_SECS;
    // §8.5: payloads ride the request until (at most once) the fallback fires.
    let mut include_payloads = true;
    let mut payload_fallback_spent = false;

    loop {
        // ── Opening (with rate-limit retry) ───────────────────────────────
        let mut rl_backoff = MIN_BACKOFF_SECS;
        let mut rl_attempt = 0;
        let events = loop {
            rl_attempt += 1;
            match open_stream(blocks.clone(), model.clone(), tools.clone(), reasoning, include_payloads).await {
                Ok(events) => break Ok(events),
                Err(LlmError::RateLimited { retry_after_secs }) => {
                    if rl_attempt > MAX_RETRIES {
                        warn!(attempts = MAX_RETRIES, "rate limited, giving up after max retries");
                        break Err(LlmError::RateLimited { retry_after_secs });
                    }
                    let wait = retry_after_secs.unwrap_or(rl_backoff);
                    let _ = resp_tx.send(ProviderResponse::Event(StreamEvent::ProviderStatus {
                        label: format!("Rate limited, retrying in {}s…", wait),
                    }));
                    tokio::select! {
                        _ = token.cancelled() => return,
                        _ = tokio::time::sleep(Duration::from_secs(wait)) => {}
                    }
                    rl_backoff = (rl_backoff * 2).min(MAX_BACKOFF_SECS);
                }
                Err(other) => break Err(other),
            }
        };

        let OpenedTurn { mut events, carried_payloads } = match events {
            Ok(turn) => turn,
            Err(e) => {
                let _ = resp_tx.send(ProviderResponse::Error(e.to_string()));
                let _ = resp_tx.send(ProviderResponse::Done);
                return;
            }
        };

        // ── Pumping ───────────────────────────────────────────────────────
        match pump_stream(&mut events, &resp_tx, &token).await {
            PumpOutcome::Finished => {
                let _ = resp_tx.send(ProviderResponse::Done);
                return;
            }
            PumpOutcome::Cancelled => return,
            PumpOutcome::Terminal(err) => {
                // ── §8.5 one-shot payload-omitting fallback ───────────────
                if carried_payloads
                    && !payload_fallback_spent
                    && matches!(err, LlmError::Api { .. })
                {
                    payload_fallback_spent = true;
                    include_payloads = false;
                    warn!(error = %err, "payload-carrying request rejected — retrying once without reasoning payloads");
                    let _ = resp_tx.send(ProviderResponse::Event(StreamEvent::ProviderStatus {
                        label: "Stored reasoning rejected — retrying without it (continuity degraded)".into(),
                    }));
                    // Discard the failed attempt's uncommitted streaming
                    // blocks before the re-open, same as a reconnect.
                    let _ = resp_tx.send(ProviderResponse::Restart);
                    continue; // → Opening, payloads off
                }
                let _ = resp_tx.send(ProviderResponse::Error(err.to_string()));
                let _ = resp_tx.send(ProviderResponse::Done);
                return;
            }
            PumpOutcome::Recoverable(err) => {
                // ── Reconnecting (restart-clean) ──────────────────────────
                reconnects += 1;
                if reconnects > MAX_RETRIES {
                    warn!(attempts = MAX_RETRIES, error = %err, "stream drop — giving up after max reconnects");
                    let _ = resp_tx.send(ProviderResponse::Error(format!(
                        "Connection interrupted after {} attempts: {}",
                        MAX_RETRIES, err
                    )));
                    let _ = resp_tx.send(ProviderResponse::Done);
                    return;
                }

                let _ = resp_tx.send(ProviderResponse::Event(StreamEvent::ProviderStatus {
                    label: "Connection lost, reconnecting…".into(),
                }));
                // Discard the turn's uncommitted streaming blocks BEFORE the
                // re-open so the regenerated stream starts clean (no dupes).
                let _ = resp_tx.send(ProviderResponse::Restart);

                tokio::select! {
                    _ = token.cancelled() => return,
                    _ = tokio::time::sleep(Duration::from_secs(reconnect_backoff)) => {}
                }
                reconnect_backoff = (reconnect_backoff * 2).min(MAX_BACKOFF_SECS);
                // loop → Opening: re-open the SAME turn (same blocks/model/tools).
            }
        }
    }
}

#[cfg(test)]
mod bind_loop_tests {
    use super::*;
    use futures::stream;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};
    use super::super::types::{StopReason, Usage};

    /// Drive `run_http_bind_loop` with a single Stream request and collect every
    /// `ProviderResponse` until the channel closes (the loop exits when its only
    /// request sender drops). Time is paused so backoff sleeps resolve instantly.
    async fn drive(
        open: impl Fn(Vec<crate::chat::Block>, ModelSelector, Vec<ToolDefinition>, Option<ReasoningLevel>) -> EventStream
            + Send
            + Sync
            + 'static,
    ) -> Vec<ProviderResponse> {
        let (req_tx, req_rx) = tokio::sync::mpsc::unbounded_channel();
        let (resp_tx, mut resp_rx) = tokio::sync::mpsc::unbounded_channel();

        let loop_handle = tokio::spawn(run_http_bind_loop(req_rx, resp_tx, move |b, m, t, r| {
            let events = open(b, m, t, r);
            async move { Ok::<_, LlmError>(events) }
        }));

        req_tx
            .send(ProviderRequest::Stream {
                blocks: vec![],
                model: ModelSelector::Lightweight,
                tools: vec![],
                reasoning: None,
            })
            .unwrap();
        drop(req_tx); // loop exits once the cycle task finishes draining requests

        let mut out = Vec::new();
        // The cycle runs in its own task; collect until the resp channel closes.
        while let Some(resp) = resp_rx.recv().await {
            let done = matches!(resp, ProviderResponse::Done);
            out.push(resp);
            if done {
                break;
            }
        }
        loop_handle.abort();
        out
    }

    fn is_status(resp: &ProviderResponse, needle: &str) -> bool {
        matches!(resp, ProviderResponse::Event(StreamEvent::ProviderStatus { label }) if label.contains(needle))
    }

    /// A recoverable mid-stream drop on the first attempt, then a clean stream:
    /// the loop emits the reconnecting status + Restart (and NO Done) between
    /// attempts, then a single Done after the successful stream finishes.
    #[tokio::test(start_paused = true)]
    async fn reconnects_then_completes() {
        let attempts = Arc::new(AtomicU32::new(0));
        let a = attempts.clone();
        let out = drive(move |_, _, _, _| {
            let n = a.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                // First attempt: connect then drop mid-stream (recoverable).
                Box::pin(stream::iter(vec![
                    Ok(StreamEvent::Connected),
                    Ok(StreamEvent::TextDelta { text: "partial".into() }),
                    Err(LlmError::Stream("error decoding response body".into())),
                ])) as EventStream
            } else {
                // Second attempt: a clean, fully-completed stream.
                Box::pin(stream::iter(vec![
                    Ok(StreamEvent::Connected),
                    Ok(StreamEvent::TextDelta { text: "regenerated".into() }),
                    Ok(StreamEvent::MessageEnd { usage: Usage::default(), stop_reason: StopReason::EndTurn }),
                ])) as EventStream
            }
        })
        .await;

        // Exactly one reconnect status + one Restart, both BEFORE any Done.
        let restart_idx = out.iter().position(|r| matches!(r, ProviderResponse::Restart)).expect("Restart emitted");
        let status_idx = out.iter().position(|r| is_status(r, "reconnecting")).expect("reconnecting status emitted");
        assert!(status_idx < restart_idx, "status precedes Restart");

        // No Error, and exactly one Done — at the very end (a reconnect is not a Done).
        assert!(!out.iter().any(|r| matches!(r, ProviderResponse::Error(_))), "no Error on eventual success");
        let done_positions: Vec<usize> = out.iter().enumerate().filter(|(_, r)| matches!(r, ProviderResponse::Done)).map(|(i, _)| i).collect();
        assert_eq!(done_positions, vec![out.len() - 1], "exactly one Done, last");
        assert!(restart_idx < done_positions[0], "Restart is emitted before the only Done");
    }

    /// A stream that always drops recoverably exhausts MAX_RETRIES reconnects,
    /// then terminates with a transport Error followed by a single Done.
    #[tokio::test(start_paused = true)]
    async fn exhausts_retries_then_errors() {
        let out = drive(|_, _, _, _| {
            Box::pin(stream::iter(vec![
                Ok(StreamEvent::Connected),
                Err(LlmError::Stream("error decoding response body".into())),
            ])) as EventStream
        })
        .await;

        // MAX_RETRIES reconnect cycles, each emitting a status + Restart, with no
        // Done interleaved among them.
        let restarts = out.iter().filter(|r| matches!(r, ProviderResponse::Restart)).count();
        assert_eq!(restarts as u32, MAX_RETRIES, "one Restart per reconnect, capped at MAX_RETRIES");

        // No Done appears before the terminal Error.
        let error_idx = out
            .iter()
            .position(|r| matches!(r, ProviderResponse::Error(e) if e.contains("Connection interrupted")))
            .expect("terminal connection error emitted");
        assert!(
            !out[..error_idx].iter().any(|r| matches!(r, ProviderResponse::Done)),
            "no Done before the terminal Error"
        );

        // Exactly one Done, and it is the final response (right after the Error).
        let done_positions: Vec<usize> = out.iter().enumerate().filter(|(_, r)| matches!(r, ProviderResponse::Done)).map(|(i, _)| i).collect();
        assert_eq!(done_positions, vec![out.len() - 1]);
        assert_eq!(error_idx, out.len() - 2, "Error immediately precedes the single Done");
    }
}

/// §8.5 payload-omitting fallback: a terminal API error from an attempt that
/// carried replayed reasoning payloads earns exactly one retry with the
/// payloads omitted; a payload-free attempt surfaces the error directly.
#[cfg(test)]
mod payload_fallback_tests {
    use super::*;
    use futures::stream;
    use std::sync::{Arc, Mutex};
    use super::super::types::{StopReason, Usage};

    /// Drive `run_http_bind_loop_with_replay` with a single Stream request,
    /// recording each attempt's `include_reasoning_payloads` knob value.
    async fn drive_replay(
        open: impl Fn(bool) -> Result<OpenedTurn, LlmError> + Send + Sync + 'static,
    ) -> (Vec<ProviderResponse>, Vec<bool>) {
        let knobs = Arc::new(Mutex::new(Vec::new()));
        let seen = knobs.clone();

        let (req_tx, req_rx) = tokio::sync::mpsc::unbounded_channel();
        let (resp_tx, mut resp_rx) = tokio::sync::mpsc::unbounded_channel();

        let loop_handle = tokio::spawn(run_http_bind_loop_with_replay(
            req_rx,
            resp_tx,
            move |_b, _m, _t, _r, include| {
                seen.lock().unwrap().push(include);
                let turn = open(include);
                async move { turn }
            },
        ));

        req_tx
            .send(ProviderRequest::Stream {
                blocks: vec![],
                model: ModelSelector::Lightweight,
                tools: vec![],
                reasoning: None,
            })
            .unwrap();
        drop(req_tx);

        let mut out = Vec::new();
        while let Some(resp) = resp_rx.recv().await {
            let done = matches!(resp, ProviderResponse::Done);
            out.push(resp);
            if done {
                break;
            }
        }
        loop_handle.abort();
        let knobs = knobs.lock().unwrap().clone();
        (out, knobs)
    }

    fn api_error_stream() -> EventStream {
        Box::pin(stream::iter(vec![
            Ok(StreamEvent::Connected),
            Ok(StreamEvent::TextDelta { text: "partial".into() }),
            Err(LlmError::Api { status: 400, message: "reasoning item invalid".into() }),
        ]))
    }

    fn clean_stream() -> EventStream {
        Box::pin(stream::iter(vec![
            Ok(StreamEvent::Connected),
            Ok(StreamEvent::TextDelta { text: "degraded but alive".into() }),
            Ok(StreamEvent::MessageEnd { usage: Usage::default(), stop_reason: StopReason::EndTurn }),
        ]))
    }

    /// Terminal Api error on a payload-carrying attempt ⇒ exactly one retry
    /// with the knob off (+ degraded-continuity status + Restart), and the
    /// turn succeeds — no Error surfaced.
    #[tokio::test(start_paused = true)]
    async fn api_error_on_payload_attempt_retries_once_without_payloads() {
        let (out, knobs) = drive_replay(|include| {
            if include {
                Ok(OpenedTurn { events: api_error_stream(), carried_payloads: true })
            } else {
                Ok(OpenedTurn { events: clean_stream(), carried_payloads: false })
            }
        })
        .await;

        assert_eq!(knobs, vec![true, false], "exactly one fallback attempt, payloads off");
        assert!(
            out.iter().any(|r| matches!(
                r,
                ProviderResponse::Event(StreamEvent::ProviderStatus { label })
                    if label.contains("continuity degraded")
            )),
            "a ProviderStatus notes the degraded continuity"
        );
        assert!(
            out.iter().any(|r| matches!(r, ProviderResponse::Restart)),
            "the failed attempt's uncommitted blocks are discarded before the re-open"
        );
        assert!(!out.iter().any(|r| matches!(r, ProviderResponse::Error(_))), "no Error on success");
        assert!(matches!(out.last(), Some(ProviderResponse::Done)));
    }

    /// The fallback attempt failing too ⇒ the error surfaces; the fallback is
    /// strictly one-shot (two attempts total, never a third).
    #[tokio::test(start_paused = true)]
    async fn second_failure_surfaces_error_after_single_fallback() {
        let (out, knobs) = drive_replay(|include| {
            Ok(OpenedTurn { events: api_error_stream(), carried_payloads: include })
        })
        .await;

        assert_eq!(knobs, vec![true, false], "one-shot: exactly two attempts");
        let error_idx = out
            .iter()
            .position(|r| matches!(r, ProviderResponse::Error(e) if e.contains("reasoning item invalid")))
            .expect("terminal error surfaced after the failed fallback");
        assert_eq!(error_idx, out.len() - 2, "Error immediately precedes the single Done");
        assert!(matches!(out.last(), Some(ProviderResponse::Done)));
    }

    /// An attempt whose build reported NO payloads gets no fallback — the
    /// terminal Api error surfaces directly after a single attempt.
    #[tokio::test(start_paused = true)]
    async fn no_payload_attempt_surfaces_error_without_retry() {
        let (out, knobs) = drive_replay(|_include| {
            Ok(OpenedTurn { events: api_error_stream(), carried_payloads: false })
        })
        .await;

        assert_eq!(knobs, vec![true], "no payloads ⇒ no fallback attempt");
        assert!(out.iter().any(|r| matches!(r, ProviderResponse::Error(_))));
        assert!(!out.iter().any(|r| matches!(r, ProviderResponse::Restart)));
        assert!(matches!(out.last(), Some(ProviderResponse::Done)));
    }
}

#[cfg(test)]
mod mask_secret_tests {
    use super::mask_secret;

    /// The D5 sweep pin: a secret containing multi-byte chars must mask by
    /// char count, not byte index — `&s[..8]` panicked mid-char.
    #[test]
    fn multibyte_secret_masks_without_panicking() {
        assert_eq!(mask_secret("ßßßßßßßßßßßßß"), "ßßßßßßßß…ßßßß");
        assert_eq!(mask_secret("ßß"), "\u{2022}\u{2022}");
    }

    #[test]
    fn ascii_secret_keeps_the_head_and_tail_shape() {
        assert_eq!(mask_secret("sk-ant-abcdefwxyz"), "sk-ant-a…wxyz");
        assert_eq!(mask_secret("short"), "\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}");
    }
}
