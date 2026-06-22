use tauri::Manager;

use crate::chat::{BusEvent, Role, StreamUsage};
use crate::llm::types::{ProviderResponse, StreamEvent};
use crate::reactivity::ReadSignal;
use crate::store::Store;
use crate::turns::EventBus;

/// Per-conversation ingestion reader on a bound provider channel.
///
/// Reads `ProviderResponse`s, persists streaming events as blocks in the DB,
/// and bridges status/completion signals to the main EventBus.
/// When latched, incoming events are silently discarded.
pub(crate) fn spawn_channel(
    conv_id: i64,
    app: tauri::AppHandle,
    provider_rx: crate::llm::ProviderRx,
    latched: ReadSignal<bool>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(run_channel(conv_id, app, provider_rx, latched))
}

async fn run_channel(
    conv_id: i64,
    app: tauri::AppHandle,
    mut provider_rx: crate::llm::ProviderRx,
    latched: ReadSignal<bool>,
) {
    let store = app.state::<Store>();
    let bus = app.state::<std::sync::Arc<EventBus>>();

    let mut current_streaming_block: Option<i64> = None;
    let mut current_thinking_block: Option<i64> = None;
    let mut content_final_received = false;
    let mut current_streaming_tool_call: Option<(i64, String, String)> = None;

    while let Some(response) = provider_rx.recv().await {
        if latched.get() {
            tracing::debug!(conversation_id = conv_id, "latched — discarding provider response");
            continue;
        }

        match response {
            ProviderResponse::Event(stream_event) => {
                let now = crate::store::now_iso8601();
                handle_stream_event(
                    conv_id,
                    stream_event,
                    now,
                    &store,
                    &bus,
                    &mut current_streaming_block,
                    &mut current_thinking_block,
                    &mut content_final_received,
                    &mut current_streaming_tool_call,
                )
                .await;
            }
            ProviderResponse::Restart => {
                // Restart-clean: a recoverable mid-stream drop. Discard the
                // turn's uncommitted streaming blocks and reset trackers so the
                // regenerated stream writes onto a clean slate with no orphans.
                match store.delete_streaming_blocks(conv_id).await {
                    Ok(deleted) => tracing::info!(
                        conversation_id = conv_id,
                        deleted,
                        "restart-clean — discarded uncommitted streaming blocks"
                    ),
                    Err(e) => tracing::error!(
                        conversation_id = conv_id,
                        error = %e,
                        "restart-clean — failed to delete streaming blocks"
                    ),
                }
                current_streaming_block = None;
                current_thinking_block = None;
                content_final_received = false;
                current_streaming_tool_call = None;
            }
            ProviderResponse::Error(error) => {
                tracing::warn!(conversation_id = conv_id, error = %error, "provider error");
                bus.send(BusEvent::StreamError {
                    conversation_id: conv_id,
                    error,
                });
            }
            ProviderResponse::Done => {
                bus.send(BusEvent::StreamClosed {
                    conversation_id: conv_id,
                });
            }
        }
    }

    tracing::info!(conversation_id = conv_id, "ingestion stopped");
}

async fn handle_stream_event(
    conv_id: i64,
    event: StreamEvent,
    now: String,
    store: &Store,
    bus: &EventBus,
    current_streaming_block: &mut Option<i64>,
    current_thinking_block: &mut Option<i64>,
    content_final_received: &mut bool,
    current_streaming_tool_call: &mut Option<(i64, String, String)>,
) {
    match event {
        StreamEvent::ProviderStatus { label } => {
            bus.send(BusEvent::StreamStatus {
                conversation_id: conv_id,
                label: "Sending…".into(),
                subtitle: Some(label),
            });
        }

        StreamEvent::Connected => {
            bus.send(BusEvent::StreamStatus {
                conversation_id: conv_id,
                label: "Waiting for response…".into(),
                subtitle: None,
            });
        }

        // ── Text blocks ──────────────────────────────────────────

        StreamEvent::TextBlockStart => {
            match store
                .insert_streaming_block(conv_id, Role::Assistant)
                .await
            {
                Ok(block_id) => {
                    *current_streaming_block = Some(block_id);
                    bus.send(BusEvent::StreamStatus {
                        conversation_id: conv_id,
                        label: String::new(),
                        subtitle: None,
                    });
                }
                Err(e) => tracing::error!(conversation_id = conv_id, error = %e, "insert streaming block failed"),
            }
        }

        StreamEvent::TextDelta { text } => {
            let block_id = match *current_streaming_block {
                Some(id) => id,
                None => match store
                    .insert_streaming_block(conv_id, Role::Assistant)
                    .await
                {
                    Ok(id) => {
                        *current_streaming_block = Some(id);
                        id
                    }
                    Err(e) => {
                        tracing::error!(conversation_id = conv_id, error = %e, "lazy insert streaming block failed");
                        return;
                    }
                },
            };
            let _ = store
                .append_to_block_by_id(block_id, "block_text", text, now)
                .await;
        }

        // ── Thinking blocks ──────────────────────────────────────

        StreamEvent::ThinkingStart => {
            match store
                .insert_streaming_thinking_block(conv_id, Role::Assistant)
                .await
            {
                Ok(block_id) => {
                    *current_thinking_block = Some(block_id);
                    bus.send(BusEvent::StreamStatus {
                        conversation_id: conv_id,
                        label: String::new(),
                        subtitle: None,
                    });
                }
                Err(e) => tracing::error!(conversation_id = conv_id, error = %e, "insert streaming thinking block failed"),
            }
        }

        StreamEvent::ThinkingDelta { text } => {
            let block_id = match *current_thinking_block {
                Some(id) => id,
                None => match store
                    .insert_streaming_thinking_block(conv_id, Role::Assistant)
                    .await
                {
                    Ok(id) => {
                        *current_thinking_block = Some(id);
                        id
                    }
                    Err(e) => {
                        tracing::error!(conversation_id = conv_id, error = %e, "lazy insert thinking block failed");
                        return;
                    }
                },
            };
            let _ = store
                .append_to_block_by_id(block_id, "block_thinking", text, now)
                .await;
        }

        StreamEvent::ThinkingEnd => {
            if let Some(block_id) = current_thinking_block.take() {
                if let Ok(Some(content)) = store.get_thinking_block_content(block_id).await {
                    if !content.is_empty() {
                        let _ = store.insert_thinking_block_with_content(conv_id, Role::Assistant, content).await;
                    }
                }
            }
        }

        // ── Data integrity final persist ─────────────────────────

        StreamEvent::ContentFinal { blocks } => {
            for block in &blocks {
                match block {
                    crate::llm::types::FinalContentBlock::Text { text } => {
                        let _ = store
                            .insert_text_block(conv_id, Role::Assistant, text.clone())
                            .await;
                    }
                    crate::llm::types::FinalContentBlock::Thinking { text } => {
                        if let Ok(block_id) =
                            store.insert_thinking_block(conv_id, Role::Assistant).await
                        {
                            let _ = store
                                .append_to_block_by_id(
                                    block_id,
                                    "block_thinking",
                                    text.clone(),
                                    now.clone(),
                                )
                                .await;
                        }
                    }
                }
            }
            *content_final_received = true;
        }

        StreamEvent::TextFinal { text } => {
            if !*content_final_received {
                let _ = store
                    .insert_text_block(conv_id, Role::Assistant, text)
                    .await;
            }
        }

        // ── Message end ──────────────────────────────────────────

        StreamEvent::MessageEnd { usage, stop_reason } => {
            if !*content_final_received {
                if let Some(block_id) = *current_streaming_block {
                    if let Ok(Some(content)) =
                        store.get_block_content(block_id, "block_text").await
                    {
                        let _ = store
                            .insert_text_block(conv_id, Role::Assistant, content)
                            .await;
                    }
                }
            }

            bus.send(BusEvent::StreamDone {
                conversation_id: conv_id,
                usage: Some(StreamUsage {
                    input_tokens: usage.input_tokens,
                    output_tokens: usage.output_tokens,
                }),
                stop_reason: Some(stop_reason),
            });

            if stop_reason == crate::llm::types::StopReason::ToolUse {
                bus.send(BusEvent::StreamStatus {
                    conversation_id: conv_id,
                    label: "Running tools…".into(),
                    subtitle: None,
                });
            }

            if stop_reason == crate::llm::types::StopReason::MaxTokens {
                let _ = store
                    .insert_status_block(
                        conv_id,
                        "error".into(),
                        Some("Context window limit reached".into()),
                    )
                    .await;
                bus.send(BusEvent::StreamError {
                    conversation_id: conv_id,
                    error: "Context window limit reached".into(),
                });
            }

            // Reset state for next turn
            *current_streaming_block = None;
            *current_thinking_block = None;
            *content_final_received = false;
            *current_streaming_tool_call = None;
        }

        // ── Tool use blocks ──────────────────────────────────────

        StreamEvent::ToolUseStart { id, name } => {
            match store
                .insert_streaming_tool_call_block(
                    conv_id,
                    Role::Assistant,
                    id.clone(),
                    name.clone(),
                )
                .await
            {
                Ok(block_id) => {
                    *current_streaming_tool_call = Some((block_id, id, name));
                }
                Err(e) => tracing::error!(conversation_id = conv_id, error = %e, "insert streaming tool call failed"),
            }
        }

        StreamEvent::ToolUseInputDelta { json } => {
            if let Some((block_id, _, _)) = current_streaming_tool_call {
                let _ = store
                    .append_to_streaming_tool_call(*block_id, json, now)
                    .await;
            }
        }

        StreamEvent::ToolUseEnd => {
            if let Some((streaming_block_id, tool_call_id, name)) =
                current_streaming_tool_call.take()
            {
                let input = store
                    .get_streaming_tool_call_input(streaming_block_id)
                    .await
                    .ok()
                    .flatten()
                    .unwrap_or_default();

                if input.is_empty() {
                    tracing::warn!(conversation_id = conv_id, tool_call_id = %tool_call_id, name = %name, "tool call with empty input — skipping");
                    return;
                }

                let _ = store
                    .insert_tool_call_block(
                        conv_id,
                        Role::Assistant,
                        tool_call_id.clone(),
                        name,
                        input,
                    )
                    .await;
                tracing::info!(conversation_id = conv_id, tool_call_id = %tool_call_id, "tool call block inserted");
            }
        }
    }
}
