//! Metadata actor — reactive watchers for derived conversation properties.
//!
//! Spawned alongside the conversation actor, managed by its lifecycle.
//!
//! Two components run per conversation:
//!
//! - **Policy watcher**: watches conversation blocks, inserts metadata requests.
//!   Pure intent — never talks to a provider.
//! - **Fulfillment actor**: watches the metadata table for unanswered requests,
//!   binds to a provider, streams the response, writes the result. Same
//!   architecture as the conversation actor: scheduler → Notify → lazy bind →
//!   ingestion reader.

use std::sync::Arc;

use tauri::Manager;

use crate::chat::{self, BusEvent};
use crate::llm::{ProviderRegistry, ProviderRequest, ProviderResponse, ProviderTx};
use crate::reactive;
use crate::store::Store;
use crate::turns::EventBus;

/// Maximum conversation blocks before we skip title derivation.
const TITLE_DERIVE_MAX_BLOCKS: usize = 8;

// ─── Policy watcher ─────────────────────────────────────────────────────────

/// Watches conversation blocks, cross-references the metadata table, and
/// expresses intent by inserting request rows. Never talks to a provider.
pub async fn run_policy_watcher(conv_id: i64, app: tauri::AppHandle) {
    let store = app.state::<Store>();
    let db_changes = store.changes.watcher();

    reactive! {
        db_changes.react();

        let block_count = store.block_count(conv_id).await.unwrap_or(0);

        if block_count > 0
            && block_count <= TITLE_DERIVE_MAX_BLOCKS
            && !store.has_metadata(conv_id, "title_request").await.unwrap_or(true)
            && !store.has_metadata(conv_id, "title_response").await.unwrap_or(true)
            && store.has_assistant_blocks(conv_id).await.unwrap_or(false)
        {
            let source_block_id = store
                .list_blocks(conv_id)
                .await
                .ok()
                .and_then(|b| b.first().map(|block| block.id));

            match store
                .insert_metadata(conv_id, "title_request", source_block_id, None)
                .await
            {
                Ok(_) => tracing::info!(conversation_id = conv_id, "title_request inserted"),
                Err(e) => tracing::error!(conversation_id = conv_id, error = %e, "title_request insert failed"),
            }
        }
    }
}

// ─── Fulfillment actor ──────────────────────────────────────────────────────

/// Spawn the fulfillment actor for a conversation. Returns join handles for
/// the scheduler and actor tasks.
pub fn spawn_fulfillment(
    conv_id: i64,
    app: tauri::AppHandle,
) -> (tokio::task::JoinHandle<()>, tokio::task::JoinHandle<()>) {
    let (request_ready_tx, request_ready_rx) = tokio::sync::mpsc::unbounded_channel();

    let scheduler = tokio::spawn(run_fulfillment_scheduler(
        conv_id,
        app.clone(),
        request_ready_tx,
    ));
    let actor = tokio::spawn(run_fulfillment_actor(conv_id, app, request_ready_rx));

    (scheduler, actor)
}

/// Watches the metadata table for unanswered requests, signals the actor.
async fn run_fulfillment_scheduler(
    conv_id: i64,
    app: tauri::AppHandle,
    request_ready: tokio::sync::mpsc::UnboundedSender<()>,
) {
    let store = app.state::<Store>();
    let db_changes = store.changes.watcher();

    reactive! {
        db_changes.react();

        if store.has_metadata(conv_id, "title_request").await.unwrap_or(false)
            && !store.has_metadata(conv_id, "title_response").await.unwrap_or(false)
        {
            let _ = request_ready.send(());
        }
    }
}

/// Waits for the scheduler signal, lazy-binds to a provider, sends the
/// stream request. The ingestion reader (spawned at bind time) handles the
/// response and writes the title_response metadata.
async fn run_fulfillment_actor(
    conv_id: i64,
    app: tauri::AppHandle,
    mut request_ready: tokio::sync::mpsc::UnboundedReceiver<()>,
) {
    let mut provider_tx: Option<ProviderTx> = None;
    let mut streaming = false;

    loop {
        if request_ready.recv().await.is_none() {
            break;
        }

        if streaming {
            continue;
        }

        let tx = match ensure_provider(conv_id, &app, &mut provider_tx).await {
            Some(tx) => tx,
            None => continue,
        };

        let store = app.state::<Store>();

        let blocks = match store.list_blocks(conv_id).await {
            Ok(b) if !b.is_empty() => b,
            _ => continue,
        };

        // Append a title instruction to the conversation blocks
        let mut title_blocks = blocks;
        title_blocks.push(chat::Block {
            id: 0,
            role: Some(chat::Role::User),
            block_type: "text".into(),
            created_at: String::new(),
            fields: {
                let mut m = serde_json::Map::new();
                m.insert(
                    "content".into(),
                    serde_json::Value::String(
                        "Generate a concise title (3-7 words) for this conversation. \
                         Return ONLY the title text, no quotes, no explanation."
                            .into(),
                    ),
                );
                m
            },
        });

        if tx
            .send(ProviderRequest::Stream {
                blocks: title_blocks,
                model: crate::llm::ModelSelector::Lightweight,
                tools: vec![],
                // Title derivation uses the lightweight model with no reasoning.
                reasoning: None,
            })
            .is_ok()
        {
            streaming = true;
        }
    }
}

/// Ingestion reader for the fulfillment actor. Collects text deltas, writes
/// `title_response` metadata, and emits `TitleUpdated` on the bus.
async fn run_fulfillment_ingestion(
    conv_id: i64,
    app: tauri::AppHandle,
    mut provider_rx: crate::llm::ProviderRx,
    streaming: Arc<std::sync::atomic::AtomicBool>,
) {
    let store = app.state::<Store>();
    let bus = app.state::<Arc<EventBus>>();

    let mut title = String::new();

    while let Some(response) = provider_rx.recv().await {
        match response {
            ProviderResponse::Event(crate::llm::types::StreamEvent::TextDelta { text }) => {
                title.push_str(&text);
            }
            ProviderResponse::Done => {
                let trimmed = title.trim().trim_matches('"').trim();

                if !trimmed.is_empty() {
                    let source_block_id = store
                        .list_blocks(conv_id)
                        .await
                        .ok()
                        .and_then(|b| b.first().map(|block| block.id));

                    let _ = store
                        .insert_metadata(conv_id, "title_response", source_block_id, Some(trimmed))
                        .await;

                    bus.send(BusEvent::TitleUpdated {
                        conversation_id: conv_id,
                        title: trimmed.to_owned(),
                    });

                    tracing::info!(conversation_id = conv_id, title = trimmed, "title derived");
                }

                title.clear();
                streaming.store(false, std::sync::atomic::Ordering::Relaxed);
            }
            ProviderResponse::Error(e) => {
                tracing::warn!(conversation_id = conv_id, error = %e, "title derivation error");
                title.clear();
                streaming.store(false, std::sync::atomic::Ordering::Relaxed);
            }
            _ => {}
        }
    }
}

// ─── Provider binding ───────────────────────────────────────────────────────

async fn ensure_provider(
    conv_id: i64,
    app: &tauri::AppHandle,
    cached_tx: &mut Option<ProviderTx>,
) -> Option<ProviderTx> {
    if let Some(tx) = cached_tx.as_ref() {
        if !tx.is_closed() {
            return Some(tx.clone());
        }
    }
    *cached_tx = None;

    let store = app.state::<Store>();
    let deferred = app.state::<crate::deferred::Deferred<ProviderRegistry>>();
    let registry = deferred.get().await;

    let conv = store.find_conversation(conv_id).await.ok()??;
    let instance = store
        .find_provider_instance(conv.model.provider_id.clone())
        .await
        .ok()??;
    let module = registry.get(&instance.provider_type)?;
    let config = module
        .get_config(conv.model.provider_id.clone())
        .await
        .ok()??;

    let (tx, rx) = module.bind(conv_id, conv.model.provider_id.clone(), config);

    let streaming = Arc::new(std::sync::atomic::AtomicBool::new(false));
    tokio::spawn(run_fulfillment_ingestion(
        conv_id,
        app.clone(),
        rx,
        streaming,
    ));

    *cached_tx = Some(tx.clone());
    tracing::info!(conversation_id = conv_id, "metadata provider bound");
    Some(tx)
}
