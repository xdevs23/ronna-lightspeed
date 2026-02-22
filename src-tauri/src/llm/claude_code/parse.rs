use serde_json::Value;
use tracing::{info, warn};

use crate::llm::types::*;

/// Tracks what kind of content block is currently open.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ActiveBlock {
    None,
    Text,
    Thinking,
    ToolUse,
}

/// Stateful parser for Claude Code CLI NDJSON stream.
///
/// Tracks state across lines because some events depend on prior context
/// (e.g. `message_stop` needs usage from the preceding `message_delta`).
pub(super) struct NdjsonParser {
    /// Usage + stop_reason from the most recent `message_delta`, consumed by `message_stop`.
    pending_end: Option<(Usage, StopReason)>,
    /// Whether `MessageEnd` has been emitted (by `message_stop` or fallback from `result`).
    message_end_emitted: bool,
    /// Whether the `result` event has been received — the true end-of-turn.
    /// CC sends events in order: stream_events → message_stop → assistant → result.
    /// Only `result` sets this, ensuring all turn events are consumed before the
    /// stream ends and the line receiver returns to the pool.
    pub(super) ended: bool,
    /// What kind of content block is currently open.
    active_block: ActiveBlock,
}

impl NdjsonParser {
    pub(super) fn new() -> Self {
        Self {
            pending_end: None,
            message_end_emitted: false,
            ended: false,
            active_block: ActiveBlock::None,
        }
    }

    pub(super) fn parse(&mut self, line: &str) -> Vec<Result<StreamEvent, LlmError>> {
        let value: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(e) => {
                warn!(line, "claude ndjson: unparseable line");
                return vec![Err(LlmError::Json(e))];
            }
        };

        let event_type = match value["type"].as_str() {
            Some(t) => t,
            None => {
                info!(line, "claude ndjson: no type field");
                return vec![];
            }
        };

        // stream_event is high-frequency — inner type logged in parse_stream_event
        if event_type != "stream_event" {
            info!(event_type, "claude ndjson event");
        }

        match event_type {
            "stream_event" => self.parse_stream_event(&value["event"]),

            "assistant" => self.parse_assistant(&value),

            "result" => self.parse_result(&value),

            "system" => {
                if let Some(version) = value["claude_code_version"].as_str() {
                    info!(version, "claude code session init");
                }
                vec![]
            }

            "rate_limit_event" => {
                let status = value["rate_limit_info"]["status"].as_str().unwrap_or("unknown");
                info!(status, "claude rate limit event");
                vec![]
            }

            other => {
                info!(event_type = other, line, "claude ndjson: unhandled event type");
                vec![]
            }
        }
    }

    /// Unwrap `stream_event` → dispatch inner Anthropic SSE event.
    fn parse_stream_event(&mut self, event: &Value) -> Vec<Result<StreamEvent, LlmError>> {
        let Some(inner_type) = event["type"].as_str() else {
            warn!("claude ndjson: stream_event missing event.type");
            return vec![];
        };

        match inner_type {
            "message_start" => {
                info!("claude stream: message_start");
                vec![]
            }

            "content_block_start" => {
                let block_type = event["content_block"]["type"].as_str().unwrap_or("unknown");
                match block_type {
                    "text" => {
                        self.active_block = ActiveBlock::Text;
                        vec![Ok(StreamEvent::TextBlockStart)]
                    }
                    "thinking" => {
                        self.active_block = ActiveBlock::Thinking;
                        vec![Ok(StreamEvent::ThinkingStart)]
                    }
                    "tool_use" => {
                        self.active_block = ActiveBlock::ToolUse;
                        let (Some(id), Some(name)) = (
                            event["content_block"]["id"].as_str(),
                            event["content_block"]["name"].as_str(),
                        ) else {
                            warn!("claude ndjson: tool_use content_block_start missing id or name");
                            return vec![];
                        };
                        vec![Ok(StreamEvent::ToolUseStart {
                            id: id.to_string(),
                            name: name.to_string(),
                        })]
                    }
                    other => {
                        self.active_block = ActiveBlock::None;
                        info!(block_type = other, "claude stream: skipping unknown content_block_start");
                        vec![]
                    }
                }
            }

            "content_block_delta" => {
                let Some(delta_type) = event["delta"]["type"].as_str() else {
                    warn!("claude ndjson: content_block_delta missing delta.type");
                    return vec![];
                };
                match delta_type {
                    "text_delta" => {
                        let Some(text) = event["delta"]["text"].as_str() else {
                            warn!("claude ndjson: text_delta missing delta.text");
                            return vec![];
                        };
                        vec![Ok(StreamEvent::TextDelta { text: text.to_string() })]
                    }
                    "thinking_delta" => {
                        let Some(text) = event["delta"]["thinking"].as_str() else {
                            warn!("claude ndjson: thinking_delta missing delta.thinking");
                            return vec![];
                        };
                        vec![Ok(StreamEvent::ThinkingDelta { text: text.to_string() })]
                    }
                    "input_json_delta" => {
                        let Some(json) = event["delta"]["partial_json"].as_str() else {
                            warn!("claude ndjson: input_json_delta missing delta.partial_json");
                            return vec![];
                        };
                        vec![Ok(StreamEvent::ToolUseInputDelta { json: json.to_string() })]
                    }
                    other => {
                        info!(delta_type = other, "claude stream: skipping unknown content_block_delta");
                        vec![]
                    }
                }
            }

            "content_block_stop" => {
                let prev = self.active_block;
                self.active_block = ActiveBlock::None;
                match prev {
                    ActiveBlock::ToolUse => vec![Ok(StreamEvent::ToolUseEnd)],
                    ActiveBlock::Thinking => vec![Ok(StreamEvent::ThinkingEnd)],
                    _ => vec![],
                }
            }

            "message_delta" => {
                // Store usage + stop_reason — emitted on message_stop.
                let stop_reason = match event["delta"]["stop_reason"].as_str() {
                    Some("tool_use") => StopReason::ToolUse,
                    Some("max_tokens") => StopReason::MaxTokens,
                    Some("end_turn") | None => StopReason::EndTurn,
                    Some(other) => {
                        warn!(stop_reason = other, "claude ndjson: unknown stop_reason");
                        StopReason::EndTurn
                    }
                };
                let usage = Usage {
                    input_tokens: event["usage"]["input_tokens"].as_u64().unwrap_or(0) as u32,
                    output_tokens: event["usage"]["output_tokens"].as_u64().unwrap_or(0) as u32,
                };
                self.pending_end = Some((usage, stop_reason));
                vec![]
            }

            "message_stop" => {
                // Emit MessageEnd with the usage stored from message_delta.
                // Do NOT set `ended` — the `result` event is the true end-of-turn.
                let (usage, stop_reason) = self.pending_end.take().unwrap_or_else(|| {
                    warn!("claude stream: message_stop without preceding message_delta");
                    (Usage::default(), StopReason::EndTurn)
                });
                self.message_end_emitted = true;
                info!("claude stream: message_stop → MessageEnd");
                vec![Ok(StreamEvent::MessageEnd { usage, stop_reason })]
            }

            other => {
                info!(inner_type = other, "claude stream: skipping unknown stream_event");
                vec![]
            }
        }
    }

    /// `assistant` event — contains the complete message. Emit as `ContentFinal`
    /// for data-integrity persist (the user can already type at this point).
    fn parse_assistant(&self, value: &Value) -> Vec<Result<StreamEvent, LlmError>> {
        let Some(content) = value["message"]["content"].as_array() else {
            warn!("claude ndjson: assistant event missing message.content array");
            return vec![];
        };

        let mut blocks = Vec::new();
        for block in content {
            match block["type"].as_str() {
                Some("thinking") => {
                    if let Some(text) = block["thinking"].as_str() {
                        blocks.push(FinalContentBlock::Thinking { text: text.to_string() });
                    }
                }
                Some("text") => {
                    if let Some(text) = block["text"].as_str() {
                        blocks.push(FinalContentBlock::Text { text: text.to_string() });
                    }
                }
                Some(other) => {
                    info!(block_type = other, "claude ndjson: skipping content block in assistant event");
                }
                None => {}
            }
        }

        if blocks.is_empty() {
            info!("claude ndjson: assistant event with no content blocks");
            return vec![];
        }

        info!(block_count = blocks.len(), "claude stream: assistant → ContentFinal");
        vec![Ok(StreamEvent::ContentFinal { blocks })]
    }

    /// `result` event — the ultimate source of truth for the response text.
    /// Emits `TextFinal` for final persist + fallback `MessageEnd` if stream_events
    /// never delivered one.
    fn parse_result(&mut self, value: &Value) -> Vec<Result<StreamEvent, LlmError>> {
        let subtype = value["subtype"].as_str().unwrap_or("unknown");
        match subtype {
            "error" => {
                let message = value["error"]["message"]
                    .as_str()
                    .unwrap_or("unknown error")
                    .to_string();
                return vec![Err(LlmError::Stream(message))];
            }
            "success" => {}
            other => {
                warn!(subtype = other, "claude ndjson: unknown result subtype");
            }
        }

        let mut events = Vec::new();

        // Final text persist
        if let Some(text) = value["result"].as_str() {
            if !text.is_empty() {
                info!(len = text.len(), "claude stream: result → TextFinal");
                events.push(Ok(StreamEvent::TextFinal { text: text.to_string() }));
            }
        }

        // Fallback MessageEnd if stream_events didn't deliver one
        if !self.message_end_emitted {
            let usage = Usage {
                input_tokens: value["usage"]["input_tokens"].as_u64().unwrap_or(0) as u32,
                output_tokens: value["usage"]["output_tokens"].as_u64().unwrap_or(0) as u32,
            };
            warn!("claude stream: no message_stop received, emitting fallback MessageEnd from result");
            events.push(Ok(StreamEvent::MessageEnd {
                usage,
                stop_reason: StopReason::EndTurn,
            }));
        }

        // `result` is the true end-of-turn — all events have been consumed.
        self.ended = true;
        info!("claude stream: result → turn ended");

        events
    }
}
