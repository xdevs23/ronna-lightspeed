use tauri::Manager;

use crate::agency::AgencyCtx;
use crate::chat::{BusEvent, Role, StreamUsage};
use crate::llm::types::{ProviderResponse, StreamEvent};
use crate::reactivity::ReadSignal;
use crate::store::Store;
use crate::tools::ToolRegistry;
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
    let registry = app.state::<ToolRegistry>();
    let ctx = AgencyCtx {
        conversation_id: conv_id,
        store: store.inner().clone(),
        bus: bus.inner().clone(),
    };

    let mut current_streaming_block: Option<i64> = None;
    let mut current_thinking_block: Option<i64> = None;
    let mut content_final_received = false;
    let mut thinking_finalized = false;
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
                    stream_event,
                    now,
                    &ctx,
                    &latched,
                    &registry,
                    &mut current_streaming_block,
                    &mut current_thinking_block,
                    &mut content_final_received,
                    &mut thinking_finalized,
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
                thinking_finalized = false;
                current_streaming_tool_call = None;
            }
            ProviderResponse::Error(error) => {
                tracing::warn!(conversation_id = conv_id, error = %error, "provider error");
                bus.send(BusEvent::StreamError {
                    conversation_id: conv_id,
                    error,
                });
                // A terminal error ends the turn without a MessageEnd, so its
                // uncommitted streaming blocks are never finalized. Discard them
                // and reset the trackers — the same clean end-state a recoverable
                // drop reaches via Restart, and that the exhausted-retry terminal
                // Error already reaches (its last Restart cleaned up first). This
                // is load-bearing, not cosmetic: the ingestion loop is long-lived
                // per conversation, so a stale `current_streaming_block` would
                // make the NEXT turn's first delta append to this failed turn's
                // orphaned block (cross-turn content bleed). Reachable from Stage
                // 2's in-band `response.failed`/`cancelled` terminals, which are
                // the first non-recoverable errors that fire after partial content.
                match store.delete_streaming_blocks(conv_id).await {
                    Ok(deleted) => tracing::info!(
                        conversation_id = conv_id,
                        deleted,
                        "provider error — discarded uncommitted streaming blocks"
                    ),
                    Err(e) => tracing::error!(
                        conversation_id = conv_id,
                        error = %e,
                        "provider error — failed to delete streaming blocks"
                    ),
                }
                current_streaming_block = None;
                current_thinking_block = None;
                content_final_received = false;
                thinking_finalized = false;
                current_streaming_tool_call = None;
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
    event: StreamEvent,
    now: String,
    ctx: &AgencyCtx,
    latched: &ReadSignal<bool>,
    registry: &ToolRegistry,
    current_streaming_block: &mut Option<i64>,
    current_thinking_block: &mut Option<i64>,
    content_final_received: &mut bool,
    thinking_finalized: &mut bool,
    current_streaming_tool_call: &mut Option<(i64, String, String)>,
) {
    let conv_id = ctx.conversation_id;
    let store = &ctx.store;
    let bus = &ctx.bus;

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

        StreamEvent::ThinkingEnd { opaque } => {
            if let Some(block_id) = current_thinking_block.take() {
                if let Ok(Some(content)) = store.get_thinking_block_content(block_id).await {
                    if !content.is_empty() {
                        // The captured continuity payload rides the same
                        // finalization INSERT as the block — immutability
                        // (§8.4 item 2): no UPDATE to a committed block.
                        let _ = store
                            .insert_thinking_block_with_content(conv_id, Role::Assistant, content, opaque)
                            .await;
                        // This turn's thinking is now persisted from the live stream.
                        // A later `ContentFinal` (Claude Code's authoritative integrity
                        // event) must not re-insert it — mirrors the text guard below.
                        *thinking_finalized = true;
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
                        // Skip if the live `ThinkingEnd` already persisted this turn's
                        // thinking — otherwise the block is written twice (the streaming
                        // finalize and this integrity persist). Symmetric to the
                        // `content_final_received` guard that protects text.
                        if !*thinking_finalized {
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
                    crate::llm::types::FinalContentBlock::Reasoning { text, opaque } => {
                        // Persisted exactly like Thinking, plus the payload —
                        // same `thinking_finalized` guard (§8.4 item 4; in
                        // practice `opaque` is always None on this path).
                        if !*thinking_finalized {
                            let _ = store
                                .insert_thinking_block_with_content(
                                    conv_id,
                                    Role::Assistant,
                                    text.clone(),
                                    opaque.clone(),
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

            if stop_reason == crate::llm::types::StopReason::ContentFilter {
                let _ = store
                    .insert_status_block(
                        conv_id,
                        "error".into(),
                        Some("Response stopped by content filter".into()),
                    )
                    .await;
                bus.send(BusEvent::StreamError {
                    conversation_id: conv_id,
                    error: "Response stopped by content filter".into(),
                });
            }

            // Reset state for next turn
            *current_streaming_block = None;
            *current_thinking_block = None;
            *content_final_received = false;
            *thinking_finalized = false;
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

                // The live-tail drive at the ingestion insert site
                // (docs/block-agency.md §6.1) — EVERY insert site drives, so
                // parallel siblings each emit their wakeup AT INSERT for the
                // HTTP providers too. The latch is re-read here, not taken
                // from the loop's entry check: an interrupt racing this
                // mid-stream insert records the block and drives nothing.
                match crate::turns::insert_streamed_tool_call(
                    ctx,
                    registry,
                    latched.get(),
                    tool_call_id.clone(),
                    name,
                    input,
                )
                .await
                {
                    Ok(block_id) => tracing::info!(
                        conversation_id = conv_id,
                        tool_call_id = %tool_call_id,
                        block_id,
                        "tool call block inserted"
                    ),
                    Err(e) => tracing::error!(
                        conversation_id = conv_id,
                        tool_call_id = %tool_call_id,
                        error = %e,
                        "tool call insert failed"
                    ),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::llm::types::{FinalContentBlock, StopReason, Usage};
    use crate::reactivity::create_signal;

    /// Drive a sequence of stream events through a single turn's ingestion,
    /// threading the per-turn mutable state exactly as `run_channel` does.
    async fn drive(ctx: &AgencyCtx, latched: bool, events: Vec<StreamEvent>) {
        let (latched, _write_latched) = create_signal(latched);
        let registry = ToolRegistry::new();
        let mut streaming_block = None;
        let mut thinking_block = None;
        let mut content_final_received = false;
        let mut thinking_finalized = false;
        let mut streaming_tool_call = None;
        for event in events {
            handle_stream_event(
                event,
                crate::store::now_iso8601(),
                ctx,
                &latched,
                &registry,
                &mut streaming_block,
                &mut thinking_block,
                &mut content_final_received,
                &mut thinking_finalized,
                &mut streaming_tool_call,
            )
            .await;
        }
    }

    async fn count_type(ctx: &AgencyCtx, ty: &str) -> usize {
        ctx.store
            .list_blocks(ctx.conversation_id)
            .await
            .unwrap()
            .iter()
            .filter(|b| b.block_type == ty)
            .count()
    }

    async fn fixture() -> (AgencyCtx, tokio::sync::broadcast::Receiver<BusEvent>) {
        let store = Store::in_memory().unwrap();
        let bus = Arc::new(EventBus::new());
        let rx = bus.subscribe_internal();
        let conv = store
            .create_conversation("p".into(), "m".into(), "m".into(), "".into())
            .await
            .unwrap();
        (AgencyCtx { conversation_id: conv, store, bus }, rx)
    }

    fn wakeups(rx: &mut tokio::sync::broadcast::Receiver<BusEvent>) -> Vec<String> {
        let mut ids = Vec::new();
        while let Ok(event) = rx.try_recv() {
            if let BusEvent::ToolCallReady { tool_call_id, .. } = event {
                ids.push(tool_call_id);
            }
        }
        ids
    }

    fn tool_use(id: &str) -> [StreamEvent; 3] {
        [
            StreamEvent::ToolUseStart { id: id.into(), name: "read_file".into() },
            StreamEvent::ToolUseInputDelta { json: "{}".into() },
            StreamEvent::ToolUseEnd,
        ]
    }

    /// F1 regression, ON THE REAL PATH: two sibling `ToolUseEnd`s through
    /// ingestion's stream-event handling emit BOTH wakeups before either
    /// result lands — the live-tail drive at the ingestion insert site
    /// (§6.1), which is what keeps parallel calls parallel for every HTTP
    /// provider. Without it the cursor alone parks on the first sibling and
    /// the second's wakeup never fires until the first resolves.
    #[tokio::test]
    async fn tool_use_end_drives_the_live_tail_for_parallel_siblings() {
        let (ctx, mut rx) = fixture().await;
        let events = tool_use("sib-1").into_iter().chain(tool_use("sib-2")).collect();
        drive(&ctx, false, events).await;

        assert_eq!(wakeups(&mut rx), vec!["sib-1", "sib-2"], "both siblings woke at insert");
        assert_eq!(count_type(&ctx, "tool_call").await, 2);
    }

    /// §5/§6.1: the live-tail drive honors the latch — an interrupt racing a
    /// mid-stream insert RECORDS the tool-call block (data, not
    /// orchestration) and drives nothing; the dangle heals on the next
    /// unlatch via the cursor.
    #[tokio::test]
    async fn latched_tool_use_end_records_the_block_and_drives_nothing() {
        let (ctx, mut rx) = fixture().await;
        drive(&ctx, true, tool_use("raced").into()).await;

        assert_eq!(count_type(&ctx, "tool_call").await, 1, "the block IS recorded");
        assert_eq!(wakeups(&mut rx), Vec::<String>::new(), "nothing acts while latched");
    }

    /// Claude Code thinking turn: the live `ThinkingEnd` finalizes the thinking
    /// block, then the authoritative `ContentFinal` integrity event arrives carrying
    /// the same thinking. It must NOT re-insert — regression for the double-insert
    /// where both paths wrote a `thinking` block (text was already guarded; thinking
    /// was not). `ContentFinal` precedes `MessageEnd`, the ordering the existing
    /// text guard already relies on.
    #[tokio::test]
    async fn content_final_does_not_duplicate_finalized_thinking() {
        let (ctx, _rx) = fixture().await;
        drive(
            &ctx,
            false,
            vec![
                StreamEvent::ThinkingStart,
                StreamEvent::ThinkingDelta { text: "reasoning ".into() },
                StreamEvent::ThinkingDelta { text: "trace".into() },
                StreamEvent::ThinkingEnd { opaque: None },
                StreamEvent::TextBlockStart,
                StreamEvent::TextDelta { text: "answer".into() },
                StreamEvent::ContentFinal {
                    blocks: vec![
                        FinalContentBlock::Thinking { text: "reasoning trace".into() },
                        FinalContentBlock::Text { text: "answer".into() },
                    ],
                },
                StreamEvent::MessageEnd {
                    usage: Usage::default(),
                    stop_reason: StopReason::EndTurn,
                },
            ],
        )
        .await;

        assert_eq!(count_type(&ctx, "thinking").await, 1, "thinking finalized exactly once");
        assert_eq!(count_type(&ctx, "text").await, 1, "text finalized exactly once");
    }

    /// A provider that emits `ThinkingEnd` but NO `ContentFinal` (OpenAI/Anthropic
    /// via the HTTP path) must still persist its thinking — the guard must not
    /// suppress the only finalization path.
    #[tokio::test]
    async fn thinking_end_without_content_final_persists() {
        let (ctx, _rx) = fixture().await;
        drive(
            &ctx,
            false,
            vec![
                StreamEvent::ThinkingStart,
                StreamEvent::ThinkingDelta { text: "hmm".into() },
                StreamEvent::ThinkingEnd { opaque: None },
                StreamEvent::TextBlockStart,
                StreamEvent::TextDelta { text: "ok".into() },
                StreamEvent::MessageEnd {
                    usage: Usage::default(),
                    stop_reason: StopReason::EndTurn,
                },
            ],
        )
        .await;

        assert_eq!(count_type(&ctx, "thinking").await, 1);
    }

    /// `ContentFinal` carrying thinking with NO prior `ThinkingEnd` (the streaming
    /// thinking block was empty / never opened) must still persist exactly one
    /// thinking block — the guard only trips when `ThinkingEnd` actually wrote one.
    #[tokio::test]
    async fn content_final_thinking_without_streaming_persists() {
        let (ctx, _rx) = fixture().await;
        drive(
            &ctx,
            false,
            vec![
                StreamEvent::ContentFinal {
                    blocks: vec![
                        FinalContentBlock::Thinking { text: "late thinking".into() },
                        FinalContentBlock::Text { text: "answer".into() },
                    ],
                },
                StreamEvent::MessageEnd {
                    usage: Usage::default(),
                    stop_reason: StopReason::EndTurn,
                },
            ],
        )
        .await;

        assert_eq!(count_type(&ctx, "thinking").await, 1);
    }

    /// `ThinkingEnd { opaque }` threads the captured continuity payload into
    /// the finalization insert — the committed thinking block reads back with
    /// the payload on its `opaque` field (write path of §8.4 items 2–3).
    #[tokio::test]
    async fn thinking_end_payload_is_persisted_with_the_block() {
        use crate::llm::types::OpaquePayload;
        let (ctx, _rx) = fixture().await;
        drive(
            &ctx,
            false,
            vec![
                StreamEvent::ThinkingDelta { text: "signed thought".into() },
                StreamEvent::ThinkingEnd {
                    opaque: Some(OpaquePayload::Anthropic { signature: "sig-abc".into() }),
                },
                StreamEvent::MessageEnd {
                    usage: Usage::default(),
                    stop_reason: StopReason::EndTurn,
                },
            ],
        )
        .await;

        let blocks = ctx.store.list_blocks(ctx.conversation_id).await.unwrap();
        let thinking = blocks
            .iter()
            .find(|b| b.block_type == "thinking")
            .expect("thinking block finalized");
        let opaque: OpaquePayload =
            serde_json::from_value(thinking.fields["opaque"].clone()).expect("payload read back");
        assert_eq!(opaque, OpaquePayload::Anthropic { signature: "sig-abc".into() });
    }

    /// `ContentFinal` carrying the new `Reasoning` variant persists exactly
    /// like `Thinking` — one block, payload threaded through, and the same
    /// `thinking_finalized` guard suppressing a duplicate after a live
    /// `ThinkingEnd` (§8.4 item 4).
    #[tokio::test]
    async fn content_final_reasoning_persists_like_thinking_with_guard() {
        let (ctx, _rx) = fixture().await;
        drive(
            &ctx,
            false,
            vec![
                StreamEvent::ContentFinal {
                    blocks: vec![FinalContentBlock::Reasoning {
                        text: "integrity reasoning".into(),
                        opaque: None,
                    }],
                },
                StreamEvent::MessageEnd {
                    usage: Usage::default(),
                    stop_reason: StopReason::EndTurn,
                },
            ],
        )
        .await;
        assert_eq!(count_type(&ctx, "thinking").await, 1);

        // Second turn: a live ThinkingEnd finalizes first — the guard must
        // suppress the ContentFinal Reasoning re-insert.
        drive(
            &ctx,
            false,
            vec![
                StreamEvent::ThinkingDelta { text: "live".into() },
                StreamEvent::ThinkingEnd { opaque: None },
                StreamEvent::ContentFinal {
                    blocks: vec![FinalContentBlock::Reasoning { text: "live".into(), opaque: None }],
                },
                StreamEvent::MessageEnd {
                    usage: Usage::default(),
                    stop_reason: StopReason::EndTurn,
                },
            ],
        )
        .await;
        assert_eq!(count_type(&ctx, "thinking").await, 2, "no duplicate from ContentFinal");
    }

    /// A `content_filter` stop inserts an error status block, mirroring the
    /// `max_tokens` arm — the turn ends with a visible explanation, not silence.
    #[tokio::test]
    async fn content_filter_stop_inserts_error_status_block() {
        let (ctx, _rx) = fixture().await;
        drive(
            &ctx,
            false,
            vec![
                StreamEvent::TextDelta { text: "partial".into() },
                StreamEvent::MessageEnd {
                    usage: Usage::default(),
                    stop_reason: StopReason::ContentFilter,
                },
            ],
        )
        .await;

        assert_eq!(count_type(&ctx, "status").await, 1, "one error status block");
    }
}
