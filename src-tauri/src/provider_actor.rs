use futures::StreamExt;
use tauri::Manager;
use tokio_util::sync::CancellationToken;

use crate::llm::types::ProviderEvent;
use crate::llm::{self, ProviderRegistry};
use crate::provider_bus::ProviderBus;
use crate::store::Store;
use crate::tools;

/// Autonomous per-conversation actor on the provider bus.
///
/// Subscribes to the `ProviderBus`. On `BlocksReady`, reads the DB,
/// resolves the provider, streams, and emits `Stream` events back.
/// On `Interrupt`, cancels the active stream. No one packs context
/// for this actor — it reads what it needs.
pub(crate) fn spawn(conv_id: i64, app: tauri::AppHandle) -> tokio::task::JoinHandle<()> {
    tokio::spawn(run(conv_id, app))
}

async fn run(conv_id: i64, app: tauri::AppHandle) {
    let provider_bus = app.state::<std::sync::Arc<ProviderBus>>();
    let mut rx = provider_bus.subscribe();
    let mut active: Option<(CancellationToken, tokio::task::JoinHandle<()>)> = None;

    loop {
        // Clean up finished streams before processing events
        if let Some((_, ref handle)) = active {
            if handle.is_finished() {
                active = None;
            }
        }

        let event = match rx.recv().await {
            Ok(e) if e.conversation_id() == conv_id => e,
            Ok(_) => continue,
            Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                tracing::warn!(conversation_id = conv_id, skipped = n, "provider actor lagged");
                continue;
            }
            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
        };

        match event {
            ProviderEvent::BlocksReady { .. } => {
                // Ignore if already streaming — the scheduler fires
                // redundantly on DB changes while we're working.
                if active.is_some() {
                    tracing::debug!(conversation_id = conv_id, "provider actor: already streaming, ignoring BlocksReady");
                    continue;
                }

                let tok = CancellationToken::new();
                let handle = tokio::spawn(run_stream(conv_id, app.clone(), tok.clone()));
                active = Some((tok, handle));
            }
            ProviderEvent::Interrupt { .. } => {
                if let Some((tok, _)) = active.take() {
                    tok.cancel();
                    tracing::info!(conversation_id = conv_id, "provider actor: stream cancelled");
                }
            }
            _ => {}
        }
    }

    tracing::info!(conversation_id = conv_id, "provider actor stopped");
}

/// Autonomously read DB, stream from provider, emit events on the provider bus.
///
/// Always emits `StreamClosed` when exiting (unless interrupted by cancel token —
/// cancellation means a new stream is taking over, so no close signal needed).
async fn run_stream(conv_id: i64, app: tauri::AppHandle, cancel: CancellationToken) {
    let provider_bus = app.state::<std::sync::Arc<ProviderBus>>();

    match build_and_stream(conv_id, &app).await {
        Ok(mut events) => {
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => {
                        tracing::debug!(conversation_id = conv_id, "stream interrupted by cancel token");
                        return; // No StreamClosed — a new stream is replacing us
                    }
                    event = events.next() => {
                        match event {
                            Some(Ok(stream_event)) => {
                                provider_bus.send(ProviderEvent::Stream {
                                    conversation_id: conv_id,
                                    event: stream_event,
                                });
                            }
                            Some(Err(e)) => {
                                provider_bus.send(ProviderEvent::StreamError {
                                    conversation_id: conv_id,
                                    error: e.to_string(),
                                });
                                break;
                            }
                            None => break, // stream ended
                        }
                    }
                }
            }
        }
        Err(e) => {
            provider_bus.send(ProviderEvent::StreamError {
                conversation_id: conv_id,
                error: e,
            });
        }
    }

    provider_bus.send(ProviderEvent::StreamClosed {
        conversation_id: conv_id,
    });
    tracing::info!(conversation_id = conv_id, "stream closed");
}

/// Read DB autonomously and open a provider stream.
async fn build_and_stream(
    conv_id: i64,
    app: &tauri::AppHandle,
) -> Result<llm::types::EventStream, String> {
    let store = app.state::<Store>();
    let deferred_registry = app.state::<crate::deferred::Deferred<ProviderRegistry>>();
    let registry = deferred_registry.get().await;

    let conv = store
        .find_conversation(conv_id)
        .await
        .map_err(|e| e.to_string())?
        .ok_or("conversation not found")?;

    let instance = store
        .find_provider_instance(conv.model.provider_id.clone())
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("provider {} not found", conv.model.provider_id))?;

    let module = registry
        .get(&instance.provider_type)
        .ok_or_else(|| format!("unknown provider type: {}", instance.provider_type))?;

    let mut config = module
        .get_config(conv.model.provider_id.clone())
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("provider {} config not found", conv.model.provider_id))?;

    let work_dir = std::env::temp_dir()
        .join("ronna-lightspeed")
        .join("providers")
        .join(&instance.name)
        .join(&instance.id)
        .join("workspace");
    std::fs::create_dir_all(&work_dir).map_err(|e| e.to_string())?;
    config["work_dir"] = serde_json::Value::String(work_dir.to_string_lossy().into_owned());

    let blocks = store
        .list_blocks(conv_id)
        .await
        .map_err(|e| e.to_string())?;

    if blocks.is_empty() {
        return Err("no blocks in conversation".into());
    }

    tracing::debug!(conversation_id = conv_id, block_count = blocks.len(), "provider actor: streaming");

    let output = module
        .stream(llm::StreamContext {
            config,
            conversation_id: conv_id,
            blocks,
            model: conv.model.external_id,
            tools: app.state::<tools::ToolRegistry>().definitions(),
        })
        .await
        .map_err(|e| e.to_string())?;

    Ok(output.events)
}
